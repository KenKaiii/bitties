pub fn protected(has: impl Fn(&str) -> bool, read: impl Fn(&str) -> Option<Vec<u8>>) -> bool {
    has("ExcludeClipboardContentFromMonitorProcessing")
        || has("Clipboard Viewer Ignore")
        || ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"]
            .iter()
            .any(|name| {
                has(name) && read(name).is_none_or(|bytes| bytes.get(..4) != Some(&[1, 0, 0, 0]))
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paste_and_history_leave_excluded_copies_alone() {
        assert!(!protected(|_| false, |_| panic!("no marker to read")));
        for marker in [
            "Clipboard Viewer Ignore",
            "ExcludeClipboardContentFromMonitorProcessing",
        ] {
            assert!(protected(|name| name == marker, |_| panic!("private copy")));
        }
        for marker in ["CanUploadToCloudClipboard", "CanIncludeInClipboardHistory"] {
            for flag in [None, Some(vec![0]), Some(vec![0; 4])] {
                assert!(protected(|name| name == marker, |_| flag.clone()));
            }
            assert!(!protected(
                |name| name == marker,
                |_| Some(vec![1, 0, 0, 0])
            ));
        }
    }
}
