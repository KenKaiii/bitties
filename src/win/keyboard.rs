//! Low-level keyboard hook on the helper thread: hold Ctrl+Win to talk, Bitties' hotkeys
//! (swallowed so the front app never acts on them too), and which keycaps are down.
//! The hook must return fast, so everything it starts runs as a helper task afterwards.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Instant;

use crate::handsfree::Taps;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, SetWindowsHookExW, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_SYSKEYDOWN,
};

use super::{after, dictate, emit, emit_text, on_helper, select};

// Ignore quick taps and Ctrl+Win+key combos (switching desktops etc.) so audio isn't muted for them.
const HOLD_MS: u32 = 200;
// An unassigned key: tapping it while Win is down stops Win's release from opening Start.
const MENU_MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
struct Keys {
    ctrl: [bool; 2],
    shift: [bool; 2],
    alt: [bool; 2],
    win: [bool; 2],
    // Non-modifier keys held right now, so auto-repeat is told apart from a new press.
    down: HashSet<u32>,
    // Key-ups of swallowed key-downs are swallowed too, so apps never see half a press.
    swallowed: HashSet<u32>,
    held: bool,
    other_key: bool,
    press: u32,
    reported: String,
    // Hands-free: when the hold began, recent taps, and a release that isn't a dictation release.
    down_at: u64,
    taps: Taps,
    ignore_release: bool,
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

thread_local! {
    static KEYS: RefCell<Keys> = RefCell::new(Keys::default());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

/// Bitties' combos with Ctrl standing in for ⌘ (the style kit and Markdown copy are macOS-only).
pub fn shortcut_event(vk: u32, mods: Modifiers) -> Option<&'static str> {
    if !mods.ctrl || !mods.shift || mods.win {
        return None;
    }
    let key = char::from_u32(vk)?;
    Some(match (mods.alt, key) {
        (false, '2') => "text-shortcut",
        (false, '4') => "screenshot-shortcut",
        (false, '5') => "window-shortcut",
        (true, '4') => "agent-shortcut",
        (true, '5') => "record-shortcut",
        (true, 'C') => "colour-shortcut",
        (true, 'V') => "plain-shortcut",
        (true, 'P') => "pin-shortcut",
        (true, 'H') => "history-shortcut",
        _ => return None,
    })
}

pub fn install() -> Result<(), String> {
    // SAFETY: a global low-level hook owned by this thread, whose message loop calls it.
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0) }
        .map(drop)
        .map_err(|err| format!("Bitties couldn't watch the keyboard: {err}"))
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points at the system's KBDLLHOOKSTRUCT for this call.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        // Bitties' own pastes and the Start-menu mask come back injected; they aren't the user.
        let injected = (info.flags.0 & LLKHF_INJECTED.0) != 0;
        let swallow = !injected
            && KEYS.with(|keys| {
                keys.try_borrow_mut()
                    .is_ok_and(|mut keys| keys.key(info.vkCode, down))
            });
        if swallow {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn is_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: reads the asynchronous key state; no pointers involved.
    unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
}

impl Keys {
    fn modifiers(&self) -> Modifiers {
        Modifiers {
            ctrl: self.ctrl.contains(&true),
            shift: self.shift.contains(&true),
            alt: self.alt.contains(&true),
            win: self.win.contains(&true),
        }
    }

    // Returns true for modifier keys after recording them.
    fn set_modifier(&mut self, vk: u32, down: bool) -> bool {
        let slot = match VIRTUAL_KEY(vk as u16) {
            VK_LCONTROL | VK_CONTROL => &mut self.ctrl[0],
            VK_RCONTROL => &mut self.ctrl[1],
            VK_LSHIFT | VK_SHIFT => &mut self.shift[0],
            VK_RSHIFT => &mut self.shift[1],
            VK_LMENU | VK_MENU => &mut self.alt[0],
            VK_RMENU => &mut self.alt[1],
            VK_LWIN => &mut self.win[0],
            VK_RWIN => &mut self.win[1],
            _ => return false,
        };
        *slot = down;
        true
    }

    // A key-up the hook never saw (Ctrl+Alt+Del, a locked screen) would leave a key stuck down.
    fn resync(&mut self, except: u32) {
        let pairs = [
            (VK_LCONTROL, VK_RCONTROL),
            (VK_LSHIFT, VK_RSHIFT),
            (VK_LMENU, VK_RMENU),
            (VK_LWIN, VK_RWIN),
        ];
        for (index, (left, right)) in pairs.into_iter().enumerate() {
            let slots = match index {
                0 => &mut self.ctrl,
                1 => &mut self.shift,
                2 => &mut self.alt,
                _ => &mut self.win,
            };
            for (slot, vk) in slots.iter_mut().zip([left, right]) {
                if u32::from(vk.0) != except && *slot && !is_down(vk) {
                    *slot = false;
                }
            }
        }
        self.down
            .retain(|&vk| vk == except || is_down(VIRTUAL_KEY(vk as u16)));
    }

    /// True when the event is Bitties' and must not reach the front app.
    fn key(&mut self, vk: u32, down: bool) -> bool {
        self.resync(vk);
        let modifier = self.set_modifier(vk, down);
        let mut swallow = false;
        if !modifier {
            let repeat = if down {
                !self.down.insert(vk)
            } else {
                self.down.remove(&vk);
                false
            };
            if !down {
                swallow = self.swallowed.remove(&vk);
            } else if self.held && !self.ignore_release {
                self.other_key = true;
                on_helper(|| dictate::stop(true));
            } else {
                swallow = self.press_key(vk, repeat);
            }
        } else if self.held
            && down
            && matches!(
                VIRTUAL_KEY(vk as u16),
                VK_LSHIFT | VK_RSHIFT | VK_SHIFT | VK_LMENU | VK_RMENU | VK_MENU
            )
        {
            self.other_key = true;
        }
        self.track_hold();
        self.report();
        swallow
    }

    fn press_key(&mut self, vk: u32, repeat: bool) -> bool {
        let key = VIRTUAL_KEY(vk as u16);
        // Esc cancels hands-free dictation.
        if key == VK_ESCAPE && dictate::is_hands_free() {
            self.swallowed.insert(vk);
            if !repeat {
                on_helper(|| dictate::stop(true));
            }
            return true;
        }
        // Esc and Space belong to an open on-screen picker (area, window, colour or recording).
        if (key == VK_ESCAPE || key == VK_SPACE) && select::is_open() {
            self.swallowed.insert(vk);
            if !repeat {
                let escape = key == VK_ESCAPE;
                on_helper(move || select::send_key(escape));
            }
            return true;
        }
        let Some(event) = shortcut_event(vk, self.modifiers()) else {
            return false;
        };
        self.swallowed.insert(vk);
        if !repeat {
            on_helper(move || emit(event));
        }
        true
    }

    fn track_hold(&mut self) {
        let mods = self.modifiers();
        let holding = mods.ctrl && mods.win;
        if holding && !self.held {
            self.held = true;
            let clean = !(mods.shift || mods.alt || !self.down.is_empty());
            let now = now_ms();
            // One tap finishes hands-free dictation; a second quick tap starts it.
            if dictate::is_hands_free() {
                self.ignore_release = true;
                on_helper(|| {
                    tap(MENU_MASK);
                    dictate::stop(false);
                });
                return;
            }
            if clean && self.taps.pressed(now) {
                self.ignore_release = true;
                on_helper(|| {
                    tap(MENU_MASK);
                    dictate::start_hands_free();
                });
                return;
            }
            self.other_key = !clean;
            self.down_at = now;
            self.press = self.press.wrapping_add(1);
            let press = self.press;
            on_helper(move || {
                // Keeps a quick Ctrl+Win tap from opening Start.
                if clean {
                    tap(MENU_MASK);
                }
                after(HOLD_MS, move || hold_elapsed(press));
            });
        } else if !holding && self.held {
            self.held = false;
            if std::mem::take(&mut self.ignore_release) {
                return;
            }
            let cancel = self.other_key;
            self.taps.released(self.down_at, now_ms(), !cancel);
            on_helper(move || dictate::stop(cancel));
        }
    }

    // Which of shift, Ctrl (the ⌘ keycaps), Alt, 2, 4, 5 and the dictation hold are down.
    fn report(&mut self) {
        let mods = self.modifiers();
        let mut keys = Vec::new();
        if mods.shift {
            keys.push("shift");
        }
        if mods.ctrl {
            keys.push("cmd");
        }
        if mods.alt {
            keys.push("alt");
        }
        for (vk, name) in [(0x32, "2"), (0x34, "4"), (0x35, "5")] {
            if self.down.contains(&vk) {
                keys.push(name);
            }
        }
        if self.held {
            keys.push("fn");
        }
        let keys = keys.join(" ");
        if keys != self.reported {
            self.reported.clone_from(&keys);
            on_helper(move || emit_text("keys", &keys));
        }
    }
}

fn hold_elapsed(press: u32) {
    let start = KEYS.with(|keys| {
        let keys = keys.borrow();
        keys.held && keys.press == press && !keys.other_key
    });
    if start {
        tap(MENU_MASK);
        dictate::start();
    }
}

fn key_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..KEYBDINPUT::default()
            },
        },
    }
}

/// Presses and releases `vk`, with `modifier` held around it unless the user already holds it.
pub fn send_keys(modifier: Option<VIRTUAL_KEY>, vk: VIRTUAL_KEY) -> bool {
    let wrap = modifier.filter(|&modifier| !is_down(modifier));
    let mut inputs = Vec::with_capacity(4);
    if let Some(modifier) = wrap {
        inputs.push(key_input(modifier, KEYBD_EVENT_FLAGS(0)));
    }
    inputs.push(key_input(vk, KEYBD_EVENT_FLAGS(0)));
    inputs.push(key_input(vk, KEYEVENTF_KEYUP));
    if let Some(modifier) = wrap {
        inputs.push(key_input(modifier, KEYEVENTF_KEYUP));
    }
    // SAFETY: the slice and the struct size describe `inputs` exactly.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    sent as usize == inputs.len()
}

fn tap(vk: VIRTUAL_KEY) {
    send_keys(None, vk);
}

pub fn modifiers_held() -> bool {
    [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(is_down)
}

#[cfg(test)]
mod tests {
    use super::{Modifiers, shortcut_event};

    const CTRL_SHIFT: Modifiers = Modifiers {
        ctrl: true,
        shift: true,
        alt: false,
        win: false,
    };
    const CTRL_ALT_SHIFT: Modifiers = Modifiers {
        alt: true,
        ..CTRL_SHIFT
    };

    #[test]
    fn ctrl_stands_in_for_cmd() {
        assert_eq!(
            shortcut_event(0x34, CTRL_SHIFT),
            Some("screenshot-shortcut")
        );
        assert_eq!(shortcut_event(0x35, CTRL_SHIFT), Some("window-shortcut"));
        assert_eq!(shortcut_event(0x32, CTRL_SHIFT), Some("text-shortcut"));
        assert_eq!(shortcut_event(0x34, CTRL_ALT_SHIFT), Some("agent-shortcut"));
        assert_eq!(
            shortcut_event(0x35, CTRL_ALT_SHIFT),
            Some("record-shortcut")
        );
        assert_eq!(
            shortcut_event(u32::from(b'C'), CTRL_ALT_SHIFT),
            Some("colour-shortcut")
        );
        assert_eq!(
            shortcut_event(u32::from(b'V'), CTRL_ALT_SHIFT),
            Some("plain-shortcut")
        );
        assert_eq!(
            shortcut_event(u32::from(b'P'), CTRL_ALT_SHIFT),
            Some("pin-shortcut")
        );
        assert_eq!(
            shortcut_event(u32::from(b'H'), CTRL_ALT_SHIFT),
            Some("history-shortcut")
        );
    }

    #[test]
    fn other_combos_reach_the_front_app() {
        assert_eq!(
            shortcut_event(u32::from(b'F'), CTRL_ALT_SHIFT),
            None,
            "style kit is macOS-only"
        );
        assert_eq!(
            shortcut_event(u32::from(b'M'), CTRL_ALT_SHIFT),
            None,
            "Markdown copy is macOS-only"
        );
        assert_eq!(shortcut_event(u32::from(b'V'), CTRL_SHIFT), None);
        let with_win = Modifiers {
            win: true,
            ..CTRL_SHIFT
        };
        assert_eq!(shortcut_event(0x34, with_win), None);
        let no_shift = Modifiers {
            shift: false,
            ..CTRL_SHIFT
        };
        assert_eq!(shortcut_event(0x34, no_shift), None);
    }
}
