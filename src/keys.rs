// Keys tab: API keys kept as Keychain generic passwords (Windows: Credential Manager generic
// credentials). Your own keys live under one service (account = name); client keys under
// another (account = client, SEPARATOR, name).
// The Keychain is the only store; listing reads names only, never the secrets.

use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

// After an hour without using Keys, the device asks for Touch ID, the password or Windows Hello again.
const IDLE: Duration = Duration::from_hours(1);
// The page shows its locked view for errors starting with these; the rest is the message.
const LOCKED: &str = "locked:";
#[cfg_attr(not(windows), allow(dead_code))]
const NO_HELLO: &str = "nohello:";
static SESSION: LazyLock<Session> = LazyLock::new(Session::default);

#[derive(Default)]
struct Session {
    operations: Mutex<()>,
    access: Mutex<Access>,
}

#[derive(Default)]
struct Access {
    // Wall-clock time, because Instant stops while a Mac sleeps.
    last_used: Option<SystemTime>,
    generation: u64,
}

const MAX_NAME_CHARS: usize = 100;
// Joins client and key name in a client key's account; names can't contain control characters.
const SEPARATOR: char = '\u{1f}';

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Store {
    Mine,
    Clients,
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
impl Store {
    fn service(self) -> &'static str {
        match self {
            Store::Mine => "com.bitties.app.api-keys",
            Store::Clients => "com.bitties.app.client-keys",
        }
    }
}

trait Backend {
    fn names(&self, store: Store) -> Result<Vec<String>, String>;
    fn get(&self, store: Store, name: &str) -> Result<String, String>;
    fn set(&mut self, store: Store, name: &str, key: &str) -> Result<(), String>;
    fn rename(&mut self, store: Store, from: &str, to: &str) -> Result<(), String>;
    fn delete(&mut self, store: Store, name: &str) -> Result<(), String>;
    fn copy(&self, text: &str) -> Result<(), String>;
}

pub fn handle(op: &str, args: &Value) -> Result<Value, String> {
    authorized(&SESSION, device::confirm, || run(&mut Keychain, op, args))
}

fn authorized<T>(
    session: &Session,
    confirm: impl FnOnce() -> Result<(), String>,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    // Keep the name check, mutation and any rollback in the same critical section.
    let _operation = session
        .operations
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut access = session
        .access
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let generation = access.generation;
    if needs_unlock(access.last_used, SystemTime::now()) {
        drop(access);
        confirm()?;
        access = session
            .access
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if access.generation != generation {
            return Err(locked());
        }
    }
    access.last_used = Some(SystemTime::now());
    drop(access);
    let result = operation();
    // A prompt can outlive Share-safe activation. Never reveal a stale reply.
    if session
        .access
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .generation
        != generation
    {
        return Err(locked());
    }
    result
}

impl Session {
    fn invalidate(&self) {
        let mut access = self.access.lock().unwrap_or_else(PoisonError::into_inner);
        access.last_used = None;
        access.generation = access.generation.wrapping_add(1);
    }
}

/// Share-safe mode: the next Keys request asks for Touch ID, the password or Windows Hello again.
pub fn lock_now() {
    SESSION.invalidate();
}

// Never unlocked this launch, idle an hour or more, or the clock went backwards.
fn needs_unlock(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.is_none_or(|last| !matches!(now.duration_since(last), Ok(idle) if idle < IDLE))
}

fn locked() -> String {
    let how = if cfg!(windows) {
        "Windows Hello"
    } else {
        "Touch ID or your password"
    };
    format!("{LOCKED}Keys are locked. Unlock them with {how}.")
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod device {
    use std::sync::mpsc;

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSError, NSString};

    use super::{LOCKED, locked};

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {}

    // LAPolicyDeviceOwnerAuthentication: Touch ID or Apple Watch, falling back to the login password.
    const DEVICE_OWNER: isize = 2;
    const PASSCODE_NOT_SET: isize = -5;

    pub fn confirm() -> Result<(), String> {
        let class = AnyClass::get(c"LAContext").ok_or_else(locked)?;
        // SAFETY: +new on LAContext returns an owned, initialised context.
        let context: Retained<AnyObject> = unsafe { msg_send![class, new] };
        let (sender, answer) = mpsc::channel();
        let reply = RcBlock::new(move |ok: Bool, error: *mut NSError| {
            // SAFETY: LocalAuthentication passes nil or a valid NSError for the length of the call.
            let code = unsafe { error.as_ref() }.map_or(0, NSError::code);
            let _ = sender.send((ok.as_bool(), code));
        });
        let reason = NSString::from_str("unlock your API keys");
        // SAFETY: the selector takes an LAPolicy (NSInteger), an NSString and a (BOOL, NSError *) block,
        // which LocalAuthentication copies; the context lives until the reply arrives below.
        unsafe {
            let (): () = msg_send![&*context, evaluatePolicy: DEVICE_OWNER, localizedReason: &*reason, reply: &*reply];
        }
        match answer.recv() {
            Ok((true, _)) => Ok(()),
            Ok((false, PASSCODE_NOT_SET)) => Err(format!(
                "{LOCKED}Set a login password for this Mac to unlock Keys."
            )),
            _ => Err(locked()),
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod device {
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    use windows::core::{HSTRING, factory};
    use windows_future::IAsyncOperation;

    use super::{LOCKED, NO_HELLO, locked};

    pub fn confirm() -> Result<(), String> {
        crate::win::init_thread(false);
        let available = UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|check| check.join())
            .map_err(|_| locked())?;
        match available {
            UserConsentVerifierAvailability::Available => {}
            UserConsentVerifierAvailability::DisabledByPolicy => {
                return Err(format!(
                    "{LOCKED}Windows Hello is off, so Keys can't unlock."
                ));
            }
            UserConsentVerifierAvailability::DeviceBusy => return Err(locked()),
            _ => {
                return Err(format!("{NO_HELLO}Set up Windows Hello to unlock Keys."));
            }
        }
        let interop: IUserConsentVerifierInterop =
            factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(|_| locked())?;
        let window = owner_window().ok_or_else(locked)?;
        // SAFETY: a live window handle and a message string Windows copies.
        let request: IAsyncOperation<UserConsentVerificationResult> = unsafe {
            interop
                .RequestVerificationForWindowAsync(window, &HSTRING::from("Unlock your API keys"))
        }
        .map_err(|_| locked())?;
        match request.join() {
            Ok(UserConsentVerificationResult::Verified) => Ok(()),
            _ => Err(locked()),
        }
    }

    // The prompt sits over Bitties' window when it's in front, else over the helper's own window.
    fn owner_window() -> Option<HWND> {
        // SAFETY: plain queries about the foreground window; the pid is written into a local.
        let front = unsafe {
            let front = GetForegroundWindow();
            let mut pid = 0u32;
            GetWindowThreadProcessId(front, Some(&raw mut pid));
            (!front.is_invalid() && pid == GetCurrentProcessId()).then_some(front)
        };
        front.or_else(crate::win::helper_hwnd)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod device {
    // Same signature as the macOS and Windows checks, which can fail; this one never does.
    #[allow(clippy::unnecessary_wraps)]
    pub fn confirm() -> Result<(), String> {
        Ok(())
    }
}

// Where a key lives: `client` present means a client key, absent or null means one of yours.
struct Slot {
    store: Store,
    account: String,
}

impl Slot {
    fn mine(name: &str) -> Self {
        Slot {
            store: Store::Mine,
            account: name.to_string(),
        }
    }

    fn client(client: &str, name: &str) -> Self {
        Slot {
            store: Store::Clients,
            account: format!("{client}{SEPARATOR}{name}"),
        }
    }

    // An existing key, named as the page sent it.
    fn existing(args: &Value, client_field: &str, name_field: &str) -> Self {
        let name = str_arg(args, name_field);
        match opt_str_arg(args, client_field) {
            Some(client) => Slot::client(client, name),
            None => Slot::mine(name),
        }
    }

    // A key about to be saved: names checked and trimmed.
    fn cleaned(
        args: &Value,
        client_field: &str,
        name_field: &str,
    ) -> Result<(Self, String), String> {
        let name = clean_name(str_arg(args, name_field), "Give the key a name.")?;
        Ok(match opt_str_arg(args, client_field) {
            Some(client) => {
                let client = clean_name(client, "Give the client a name.")?;
                let label = format!("{client}'s {name}");
                (Slot::client(&client, &name), label)
            }
            None => (Slot::mine(&name), name),
        })
    }

    fn taken_message(&self, label: &str) -> String {
        match self.store {
            Store::Mine => format!("You already have a key named \"{label}\"."),
            Store::Clients => format!("You already have {label}."),
        }
    }

    fn reply(&self) -> Value {
        match self.store {
            Store::Mine => json!({ "name": self.account }),
            Store::Clients => client_entry(&self.account),
        }
    }
}

fn run(backend: &mut impl Backend, op: &str, args: &Value) -> Result<Value, String> {
    match op {
        "list" if str_arg(args, "scope") == "clients" => {
            Ok(json!(client_entries(backend.names(Store::Clients)?)))
        }
        "list" => Ok(json!(sorted_names(backend.names(Store::Mine)?))),
        "add" => {
            let (slot, label) = Slot::cleaned(args, "client", "name")?;
            let key = key_arg(args, "key")?.ok_or("Paste the key.")?;
            if name_taken(&backend.names(slot.store)?, &slot.account, None) {
                return Err(slot.taken_message(&label));
            }
            backend.set(slot.store, &slot.account, key)?;
            Ok(slot.reply())
        }
        "update" => {
            let old = Slot::existing(args, "client", "name");
            let (new, label) = Slot::cleaned(args, "newClient", "newName")?;
            if old.store != new.store {
                return Err("A key can't move between your keys and a client's.".to_string());
            }
            let key = key_arg(args, "key")?;
            let (store, from, to) = (new.store, old.account.as_str(), new.account.as_str());
            let names = backend.names(store)?;
            if !names.contains(&old.account) {
                return Err("That key is gone. Reopen Keys and try again.".to_string());
            }
            if from != to {
                if name_taken(&names, to, Some(from)) {
                    return Err(new.taken_message(&label));
                }
                backend.rename(store, from, to)?;
            }
            if let Some(key) = key
                && let Err(err) = backend.set(store, to, key)
            {
                if from != to && backend.rename(store, to, from).is_err() {
                    return Err(format!(
                        "{err} Couldn't undo the rename. Reopen Keys and check both names before retrying."
                    ));
                }
                return Err(err);
            }
            Ok(new.reply())
        }
        "reveal" => {
            let slot = Slot::existing(args, "client", "name");
            Ok(json!(backend.get(slot.store, &slot.account)?))
        }
        "copy" => {
            let slot = Slot::existing(args, "client", "name");
            let key = backend.get(slot.store, &slot.account)?;
            backend.copy(&key)?;
            Ok(Value::Null)
        }
        "delete" => {
            let slot = Slot::existing(args, "client", "name");
            backend.delete(slot.store, &slot.account)?;
            Ok(Value::Null)
        }
        _ => Err(format!("Unknown keys operation: {op}")),
    }
}

fn str_arg<'a>(args: &'a Value, field: &str) -> &'a str {
    args.get(field).and_then(Value::as_str).unwrap_or_default()
}

// Missing or null means "not a client key".
fn opt_str_arg<'a>(args: &'a Value, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str)
}

fn client_entry(account: &str) -> Value {
    let (client, name) = account.split_once(SEPARATOR).unwrap_or(("", account));
    json!({ "client": client, "name": name })
}

// Sorted by client, then key name, both ignoring case.
fn client_entries(accounts: Vec<String>) -> Vec<Value> {
    let mut accounts = accounts;
    accounts.sort_by(|a, b| {
        let key = |s: &String| {
            let (client, name) = s.split_once(SEPARATOR).unwrap_or(("", s));
            (client.to_lowercase(), name.to_lowercase())
        };
        key(a).cmp(&key(b)).then_with(|| a.cmp(b))
    });
    accounts.dedup();
    accounts
        .iter()
        .map(|account| client_entry(account))
        .collect()
}

// Missing or null means "keep the current key"; an empty string is a mistake.
fn key_arg<'a>(args: &'a Value, field: &str) -> Result<Option<&'a str>, String> {
    match args.get(field).and_then(Value::as_str) {
        None => Ok(None),
        Some(key) if key.trim().is_empty() => Err("The key can't be empty.".to_string()),
        Some(key) => Ok(Some(key)),
    }
}

fn clean_name(raw: &str, missing: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(missing.to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("Names can't contain tabs or line breaks.".to_string());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "Keep the name to {MAX_NAME_CHARS} characters or fewer."
        ));
    }
    Ok(name.to_string())
}

fn sorted_names(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    names.dedup();
    names
}

// Case-insensitive; `except` is the key being renamed, so "openai" → "OpenAI" is allowed.
fn name_taken(names: &[String], name: &str, except: Option<&str>) -> bool {
    let wanted = name.to_lowercase();
    names
        .iter()
        .filter(|existing| Some(existing.as_str()) != except)
        .any(|existing| existing.to_lowercase() == wanted)
}

struct Keychain;

#[cfg(target_os = "macos")]
const CONCEALED_TYPE: &str = "org.nspasteboard.ConcealedType";

#[cfg(target_os = "macos")]
impl Keychain {
    fn error(err: security_framework::base::Error) -> String {
        match err.code() {
            -25300 => "That key is gone.".to_string(),
            -25299 => "A key with that name already exists.".to_string(),
            -128 => "Keychain access was cancelled.".to_string(),
            _ => format!("Keychain error: {err}"),
        }
    }

    fn item(store: Store, name: &str) -> security_framework::item::ItemSearchOptions {
        let mut search = security_framework::item::ItemSearchOptions::new();
        search
            .class(security_framework::item::ItemClass::generic_password())
            .service(store.service())
            .account(name);
        search
    }
}

#[cfg(target_os = "macos")]
impl Backend for Keychain {
    fn names(&self, store: Store) -> Result<Vec<String>, String> {
        use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
        let found = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service(store.service())
            .load_attributes(true)
            .limit(Limit::All)
            .search();
        match found {
            Ok(items) => Ok(items
                .iter()
                .filter_map(|item| item.simplify_dict()?.remove("acct"))
                .collect()),
            Err(err) if err.code() == -25300 => Ok(Vec::new()),
            Err(err) => Err(Self::error(err)),
        }
    }

    fn get(&self, store: Store, name: &str) -> Result<String, String> {
        let bytes = security_framework::passwords::get_generic_password(store.service(), name)
            .map_err(Self::error)?;
        String::from_utf8(bytes).map_err(|_| "That key isn't readable text.".to_string())
    }

    fn set(&mut self, store: Store, name: &str, key: &str) -> Result<(), String> {
        security_framework::passwords::set_generic_password(store.service(), name, key.as_bytes())
            .map_err(Self::error)
    }

    // Changes the account in place, so the secret is never read or rewritten.
    fn rename(&mut self, store: Store, from: &str, to: &str) -> Result<(), String> {
        let mut update = security_framework::item::ItemUpdateOptions::new();
        update.set_account_name(to);
        security_framework::item::update_item(&Self::item(store, from), &update)
            .map_err(Self::error)
    }

    fn delete(&mut self, store: Store, name: &str) -> Result<(), String> {
        security_framework::passwords::delete_generic_password(store.service(), name)
            .map_err(Self::error)
    }

    fn copy(&self, text: &str) -> Result<(), String> {
        use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions};
        use objc2_foundation::NSString;
        objc2::rc::autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard
                .prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
            // Don't publish a secret unless the concealment flag is already in place.
            let wrote = pasteboard
                .setString_forType(&NSString::from_str(""), &NSString::from_str(CONCEALED_TYPE))
                && pasteboard.setString_forType(
                    &NSString::from_str(text),
                    &NSString::from_str("public.utf8-plain-text"),
                );
            if wrote {
                Ok(())
            } else {
                Err("Couldn't copy to the clipboard.".to_string())
            }
        })
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
const UNSUPPORTED: &str = "API keys need the macOS Keychain or Windows Credential Manager.";

#[cfg(not(any(target_os = "macos", windows)))]
impl Backend for Keychain {
    fn names(&self, _store: Store) -> Result<Vec<String>, String> {
        Err(UNSUPPORTED.to_string())
    }
    fn get(&self, _store: Store, _name: &str) -> Result<String, String> {
        Err(UNSUPPORTED.to_string())
    }
    fn set(&mut self, _store: Store, _name: &str, _key: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }
    fn rename(&mut self, _store: Store, _from: &str, _to: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }
    fn delete(&mut self, _store: Store, _name: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }
    fn copy(&self, _text: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }
}

/// Credential Manager target for a key: `<service>/<account>`.
#[cfg_attr(not(windows), allow(dead_code))]
fn credential_target(store: Store, account: &str) -> String {
    format!("{}/{account}", store.service())
}

// Credential Manager limits a generic credential's secret to 5 × 512 bytes.
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_CREDENTIAL_BYTES: usize = 2560;

#[cfg_attr(not(windows), allow(dead_code))]
fn check_credential_size(key: &str) -> Result<(), String> {
    if key.len() > MAX_CREDENTIAL_BYTES {
        return Err(format!(
            "Too long: Credential Manager holds {MAX_CREDENTIAL_BYTES} bytes max."
        ));
    }
    Ok(())
}

// Credential Manager matches target names without case, so "openai" → "OpenAI" is one credential.
#[cfg_attr(not(windows), allow(dead_code))]
fn same_target(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

// Win32 calls need `unsafe`; each block says why it's sound.
#[cfg(windows)]
#[allow(unsafe_code)]
mod credentials {
    use super::{Backend, Keychain, Store, check_credential_size, credential_target, same_target};
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
        CredFree, CredReadW, CredWriteW,
    };
    use windows::core::{PCWSTR, PWSTR};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn error(err: &windows::core::Error) -> String {
        if err.code() == ERROR_NOT_FOUND.to_hresult() {
            "That key is gone.".to_string()
        } else {
            format!("Credential Manager error: {}", err.message())
        }
    }

    impl Backend for Keychain {
        fn names(&self, store: Store) -> Result<Vec<String>, String> {
            let prefix = format!("{}/", store.service());
            let filter = wide(&format!("{prefix}*"));
            let mut count = 0u32;
            let mut list: *mut *mut CREDENTIALW = std::ptr::null_mut();
            // SAFETY: Windows fills `list` with `count` credential pointers, freed by CredFree
            // below; only names are read, never the secrets.
            unsafe {
                if let Err(err) =
                    CredEnumerateW(PCWSTR(filter.as_ptr()), None, &raw mut count, &raw mut list)
                {
                    return if err.code() == ERROR_NOT_FOUND.to_hresult() {
                        Ok(Vec::new())
                    } else {
                        Err(error(&err))
                    };
                }
                let mut names = Vec::with_capacity(count as usize);
                for index in 0..count as usize {
                    let credential = &**list.add(index);
                    // The account keeps its exact case; the target's case may lag a rename.
                    let name = credential
                        .UserName
                        .to_string()
                        .ok()
                        .filter(|name| !name.is_empty())
                        .or_else(|| {
                            let target = credential.TargetName.to_string().ok()?;
                            target.get(prefix.len()..).map(str::to_string)
                        });
                    names.extend(name);
                }
                CredFree(list.cast());
                Ok(names)
            }
        }

        fn get(&self, store: Store, name: &str) -> Result<String, String> {
            let target = wide(&credential_target(store, name));
            let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
            // SAFETY: on success `credential` points at a block Windows owns until CredFree;
            // the secret is copied out of its blob before that.
            unsafe {
                CredReadW(
                    PCWSTR(target.as_ptr()),
                    CRED_TYPE_GENERIC,
                    None,
                    &raw mut credential,
                )
                .map_err(|err| error(&err))?;
                let blob = std::slice::from_raw_parts(
                    (*credential).CredentialBlob,
                    (*credential).CredentialBlobSize as usize,
                )
                .to_vec();
                CredFree(credential.cast());
                String::from_utf8(blob).map_err(|_| "That key isn't readable text.".to_string())
            }
        }

        fn set(&mut self, store: Store, name: &str, key: &str) -> Result<(), String> {
            check_credential_size(key)?;
            let mut target = wide(&credential_target(store, name));
            let mut account = wide(name);
            let mut secret = key.as_bytes().to_vec();
            let size = u32::try_from(secret.len()).map_err(|_| "That key is too long to store.")?;
            let credential = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target.as_mut_ptr()),
                CredentialBlobSize: size,
                CredentialBlob: secret.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                UserName: PWSTR(account.as_mut_ptr()),
                ..CREDENTIALW::default()
            };
            // SAFETY: every pointer in `credential` points into locals that outlive the call.
            unsafe { CredWriteW(&raw const credential, 0) }.map_err(|err| error(&err))
        }

        // Credential Manager can't rename, so the key is written under the new name first and
        // the old one removed only once that worked.
        fn rename(&mut self, store: Store, from: &str, to: &str) -> Result<(), String> {
            let key = self.get(store, from)?;
            self.set(store, to, &key)?;
            if !same_target(from, to)
                && let Err(err) = self.delete(store, from)
            {
                if self.delete(store, to).is_err() {
                    return Err(format!(
                        "{err} Couldn't undo the copy. Reopen Keys and check both names before retrying."
                    ));
                }
                return Err(err);
            }
            Ok(())
        }

        fn delete(&mut self, store: Store, name: &str) -> Result<(), String> {
            let target = wide(&credential_target(store, name));
            // SAFETY: `target` is NUL-terminated and outlives the call.
            unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) }
                .map_err(|err| error(&err))
        }

        // Kept out of Windows' clipboard history and cloud clipboard.
        fn copy(&self, text: &str) -> Result<(), String> {
            crate::win::clipboard::set_secret_text(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Backend, SEPARATOR, Store, check_credential_size, clean_name, credential_target,
        name_taken, run, same_target, sorted_names,
    };
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    // In-memory stand-in so tests never touch the real Keychain.
    #[derive(Default)]
    struct Fake {
        items: BTreeMap<String, String>,
        clients: BTreeMap<String, String>,
        clipboard: RefCell<Option<String>>,
        fail_set: bool,
        fail_rename_to: Option<String>,
    }

    impl Fake {
        fn store(&self, store: Store) -> &BTreeMap<String, String> {
            match store {
                Store::Mine => &self.items,
                Store::Clients => &self.clients,
            }
        }
        fn store_mut(&mut self, store: Store) -> &mut BTreeMap<String, String> {
            match store {
                Store::Mine => &mut self.items,
                Store::Clients => &mut self.clients,
            }
        }
    }

    impl Backend for Fake {
        fn names(&self, store: Store) -> Result<Vec<String>, String> {
            Ok(self.store(store).keys().cloned().collect())
        }
        fn get(&self, store: Store, name: &str) -> Result<String, String> {
            self.store(store)
                .get(name)
                .cloned()
                .ok_or("gone".to_string())
        }
        fn set(&mut self, store: Store, name: &str, key: &str) -> Result<(), String> {
            if self.fail_set {
                return Err("denied".to_string());
            }
            self.store_mut(store)
                .insert(name.to_string(), key.to_string());
            Ok(())
        }
        fn rename(&mut self, store: Store, from: &str, to: &str) -> Result<(), String> {
            if self.fail_rename_to.as_deref() == Some(to) {
                return Err("denied".to_string());
            }
            let items = self.store_mut(store);
            let key = items.remove(from).ok_or("gone")?;
            items.insert(to.to_string(), key);
            Ok(())
        }
        fn delete(&mut self, store: Store, name: &str) -> Result<(), String> {
            self.store_mut(store)
                .remove(name)
                .map(|_| ())
                .ok_or("gone".to_string())
        }
        fn copy(&self, text: &str) -> Result<(), String> {
            *self.clipboard.borrow_mut() = Some(text.to_string());
            Ok(())
        }
    }

    fn fake(items: &[(&str, &str)]) -> Fake {
        Fake {
            items: items
                .iter()
                .map(|(n, k)| ((*n).to_string(), (*k).to_string()))
                .collect(),
            ..Fake::default()
        }
    }

    #[test]
    fn credentials_are_named_by_service_and_bounded() {
        assert_eq!(
            credential_target(Store::Mine, "OpenAI"),
            "com.bitties.app.api-keys/OpenAI"
        );
        assert_eq!(
            credential_target(Store::Clients, &format!("Acme{SEPARATOR}Stripe")),
            format!("com.bitties.app.client-keys/Acme{SEPARATOR}Stripe")
        );
        assert!(check_credential_size(&"k".repeat(2560)).is_ok());
        assert!(check_credential_size(&"k".repeat(2561)).is_err());
        assert!(same_target("openai", "OpenAI"));
        assert!(!same_target("openai", "OpenAI 2"));
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        let clean = |raw: &str| clean_name(raw, "missing");
        assert_eq!(clean("  OpenAI  "), Ok("OpenAI".to_string()));
        assert_eq!(clean("   "), Err("missing".to_string()));
        assert!(clean(&"a".repeat(100)).is_ok());
        assert!(clean(&"a".repeat(101)).is_err());
        // Counted in characters, not bytes.
        assert!(clean(&"é".repeat(100)).is_ok());
        // Control characters would break the client/name split.
        assert!(clean(&format!("Acme{SEPARATOR}Stripe")).is_err());
        assert!(clean("two\nlines").is_err());
    }

    fn client(name: &str, key: &str) -> Value {
        json!({ "client": "Acme", "name": name, "key": key })
    }

    #[test]
    fn client_keys_are_separate_from_yours_and_grouped_by_client() {
        let mut store = fake(&[("Stripe", "mine")]);
        // Same key name as one of yours, and across two clients: all allowed.
        assert_eq!(
            run(&mut store, "add", &client(" Stripe ", "acme-1")),
            Ok(json!({ "client": "Acme", "name": "Stripe" }))
        );
        run(
            &mut store,
            "add",
            &json!({ "client": "Beta Co", "name": "Stripe", "key": "beta-1" }),
        )
        .unwrap();
        run(&mut store, "add", &client("OpenAI", "acme-2")).unwrap();
        // Same client and name, any case: refused.
        assert_eq!(
            run(
                &mut store,
                "add",
                &json!({ "client": "acme", "name": "stripe", "key": "x" })
            ),
            Err("You already have acme's stripe.".to_string())
        );
        assert_eq!(
            run(
                &mut store,
                "add",
                &json!({ "client": " ", "name": "A", "key": "x" })
            ),
            Err("Give the client a name.".to_string())
        );

        assert_eq!(
            run(&mut store, "list", &json!({ "scope": "clients" })),
            Ok(json!([
                { "client": "Acme", "name": "OpenAI" },
                { "client": "Acme", "name": "Stripe" },
                { "client": "Beta Co", "name": "Stripe" },
            ]))
        );
        assert_eq!(run(&mut store, "list", &Value::Null), Ok(json!(["Stripe"])));
        assert_eq!(
            run(
                &mut store,
                "reveal",
                &json!({ "client": "Beta Co", "name": "Stripe" })
            ),
            Ok(json!("beta-1"))
        );
        assert_eq!(
            run(&mut store, "reveal", &json!({ "name": "Stripe" })),
            Ok(json!("mine"))
        );
        run(
            &mut store,
            "copy",
            &json!({ "client": "Acme", "name": "OpenAI" }),
        )
        .unwrap();
        assert_eq!(store.clipboard.borrow().as_deref(), Some("acme-2"));
        run(
            &mut store,
            "delete",
            &json!({ "client": "Acme", "name": "OpenAI" }),
        )
        .unwrap();
        assert_eq!(store.clients.len(), 2);
        assert_eq!(store.items.len(), 1);
    }

    #[test]
    fn client_keys_can_be_renamed_or_moved_to_another_client() {
        let mut store = fake(&[]);
        run(&mut store, "add", &client("Stripe", "sk-1")).unwrap();
        let moved = json!({
            "client": "Acme", "name": "Stripe",
            "newClient": "Acme Ltd", "newName": "Stripe live", "key": null,
        });
        assert_eq!(
            run(&mut store, "update", &moved),
            Ok(json!({ "client": "Acme Ltd", "name": "Stripe live" }))
        );
        let account = format!("Acme Ltd{SEPARATOR}Stripe live");
        assert_eq!(
            store.clients.get(&account).map(String::as_str),
            Some("sk-1")
        );
        assert_eq!(store.clients.len(), 1);
        // A client key can't become one of yours by editing.
        let to_mine = json!({ "client": "Acme Ltd", "name": "Stripe live", "newName": "Stripe" });
        assert!(run(&mut store, "update", &to_mine).is_err());
    }

    #[test]
    fn names_sort_case_insensitively() {
        let names = vec![
            "stripe".into(),
            "Anthropic".into(),
            "openai".into(),
            "GitHub".into(),
        ];
        assert_eq!(
            sorted_names(names),
            vec!["Anthropic", "GitHub", "openai", "stripe"]
        );
    }

    #[test]
    fn duplicates_ignore_case_except_the_key_being_renamed() {
        let names = vec!["OpenAI".to_string(), "Stripe".to_string()];
        assert!(name_taken(&names, "openai", None));
        assert!(!name_taken(&names, "Anthropic", None));
        assert!(!name_taken(&names, "openai", Some("OpenAI")));
        assert!(name_taken(&names, "stripe", Some("OpenAI")));
    }

    #[test]
    fn add_rejects_duplicates_and_empty_keys() {
        let mut store = fake(&[("OpenAI", "sk-1")]);
        assert!(
            run(
                &mut store,
                "add",
                &json!({ "name": "openai", "key": "sk-2" })
            )
            .is_err()
        );
        assert!(run(&mut store, "add", &json!({ "name": "Stripe", "key": "  " })).is_err());
        assert!(run(&mut store, "add", &json!({ "name": "Stripe" })).is_err());
        assert_eq!(
            run(
                &mut store,
                "add",
                &json!({ "name": " Stripe ", "key": "sk_live" })
            ),
            Ok(json!({ "name": "Stripe" }))
        );
        assert_eq!(store.items.get("OpenAI").map(String::as_str), Some("sk-1"));
        assert_eq!(
            store.items.get("Stripe").map(String::as_str),
            Some("sk_live")
        );
    }

    #[test]
    fn update_renames_and_changes_keys() {
        let mut store = fake(&[("openai", "sk-1"), ("Stripe", "sk_live")]);
        run(
            &mut store,
            "update",
            &json!({ "name": "openai", "newName": "OpenAI" }),
        )
        .unwrap();
        assert_eq!(store.items.get("OpenAI").map(String::as_str), Some("sk-1"));
        assert!(!store.items.contains_key("openai"));

        run(
            &mut store,
            "update",
            &json!({ "name": "OpenAI", "newName": "OpenAI", "key": "sk-2" }),
        )
        .unwrap();
        assert_eq!(store.items.get("OpenAI").map(String::as_str), Some("sk-2"));

        assert!(
            run(
                &mut store,
                "update",
                &json!({ "name": "OpenAI", "newName": "stripe" })
            )
            .is_err()
        );
        assert_eq!(store.items.len(), 2);
    }

    #[test]
    fn failed_key_save_undoes_the_rename() {
        let mut store = fake(&[("OpenAI", "sk-1")]);
        store.fail_set = true;
        let args = json!({ "name": "OpenAI", "newName": "Work", "key": "sk-2" });
        assert_eq!(run(&mut store, "update", &args), Err("denied".to_string()));
        assert_eq!(store.items.get("OpenAI").map(String::as_str), Some("sk-1"));
        assert!(!store.items.contains_key("Work"));
    }

    #[test]
    fn rollback_failure_is_visible_and_a_stale_update_cannot_recreate_a_key() {
        let mut store = fake(&[("Old", "dummy")]);
        store.fail_set = true;
        store.fail_rename_to = Some("Old".into());
        let args = json!({ "name": "Old", "newName": "New", "key": "replacement" });
        let error = run(&mut store, "update", &args).unwrap_err();
        assert!(error.contains("Couldn't undo"));
        assert!(!error.contains("dummy"));
        store.fail_set = false;
        let stale = json!({ "name": "Old", "newName": "Old", "key": "replacement" });
        assert!(run(&mut store, "update", &stale).is_err());
        assert_eq!(store.items.len(), 1);
        assert_eq!(store.items["New"], "dummy");
    }

    #[test]
    fn competing_saves_hold_the_operation_lock_until_complete() {
        use std::sync::{Barrier, Mutex};
        let session = super::Session::default();
        let store = Mutex::new(fake(&[]));
        let start = Barrier::new(2);
        let add = |name| {
            start.wait();
            super::authorized(
                &session,
                || Ok(()),
                || {
                    assert!(session.operations.try_lock().is_err());
                    assert!(session.access.try_lock().is_ok());
                    run(
                        &mut *store.lock().unwrap(),
                        "add",
                        &json!({"name":name,"key":"dummy"}),
                    )
                },
            )
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(|| add("Test"));
            let second = add("test");
            assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
        });
        assert_eq!(store.lock().unwrap().items.len(), 1);
    }

    #[test]
    fn share_safe_invalidates_pending_prompts_and_replies() {
        let session = super::Session::default();
        let invalidate = || {
            assert!(session.access.try_lock().is_ok());
            session.invalidate();
            Ok(())
        };
        let denied: Result<(), _> =
            super::authorized(&session, invalidate, || panic!("stale prompt"));
        assert_eq!(denied, Err(super::locked()));
        assert_eq!(
            super::authorized(&session, || Ok(()), invalidate),
            Err(super::locked())
        );
        assert!(session.access.lock().unwrap().last_used.is_none());
    }

    #[test]
    fn share_safe_forces_new_confirmation() {
        super::authorized(&super::SESSION, || Ok(()), || Ok(())).unwrap();
        super::lock_now();
        let denied: Result<(), _> = super::authorized(
            &super::SESSION,
            || Err("locked".into()),
            || panic!("access without confirmation"),
        );
        assert_eq!(denied, Err("locked".into()));
    }

    #[test]
    fn list_reveal_copy_and_delete() {
        let mut store = fake(&[("b", "2"), ("A", "1")]);
        assert_eq!(run(&mut store, "list", &Value::Null), Ok(json!(["A", "b"])));
        assert_eq!(
            run(&mut store, "reveal", &json!({ "name": "A" })),
            Ok(json!("1"))
        );
        run(&mut store, "copy", &json!({ "name": "b" })).unwrap();
        assert_eq!(store.clipboard.borrow().as_deref(), Some("2"));
        run(&mut store, "delete", &json!({ "name": "A" })).unwrap();
        assert_eq!(run(&mut store, "list", &Value::Null), Ok(json!(["b"])));
        assert!(run(&mut store, "nope", &Value::Null).is_err());
    }

    #[test]
    fn unlock_is_asked_after_an_hour_idle() {
        use super::{IDLE, needs_unlock};
        use std::time::{Duration, SystemTime};
        let now = SystemTime::now();
        assert!(needs_unlock(None, now));
        assert!(!needs_unlock(Some(now), now));
        assert!(!needs_unlock(
            Some(now - IDLE + Duration::from_secs(1)),
            now
        ));
        assert!(needs_unlock(Some(now - IDLE), now));
        assert!(needs_unlock(Some(now - Duration::from_hours(8)), now));
        // A clock set backwards locks rather than trusting the old time.
        assert!(needs_unlock(Some(now + Duration::from_secs(60)), now));
    }
}
