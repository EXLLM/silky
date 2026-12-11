//! Which URLs the platforms hand to the system to open.

/// Whether `url` may be opened by the system. URLs can come from untrusted
/// content, such as a link in a chat message, so local files, content
/// providers, inline script or data documents and handlers known to run or
/// fetch something on their own (remote shares, Windows diagnostics and search
/// handlers, Android intents) are refused, as is anything without a well-formed
/// scheme (RFC 3986: a letter, then letters, digits, `+`, `-` or `.`).
pub(crate) fn is_openable_url(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    // 只有一个字母的不是协议，是 Windows 的盘符：`C:\Windows\System32\calc.exe` 交给系统就是直接运行
    let well_formed = scheme.len() > 1
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    well_formed
        && !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "file" | "content" | "javascript" | "vbscript" | "data" | "blob" | "filesystem" | "view-source" | "jar"
                | "smb" | "nfs" | "dav" | "ms-msdt" | "search-ms" | "search" | "ms-officecmd" | "ms-word" | "ms-excel"
                | "ms-powerpoint" | "intent" | "android-app"
        )
}

#[cfg(test)]
mod tests {
    use super::is_openable_url;

    #[test]
    fn opens_web_and_app_links() {
        for url in [
            "https://example.com/path?q=1",
            "http://example.com",
            "mailto:someone@example.com",
            "tel:+1-555-0100",
            "geo:0,0?q=coffee",
            "x-app+v2.beta://open",
        ] {
            assert!(is_openable_url(url), "{url}");
        }
    }

    #[test]
    fn refuses_local_and_script_urls() {
        for url in [
            "file:///data/data/dev.silky.chat/shared_prefs/x.xml",
            "FILE:///etc/hosts",
            "content://com.android.contacts/contacts",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "smb://attacker/share",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=x&crumb=location:\\\\attacker\\share",
            "intent://x#Intent;component=a/b;end",
            "C:\\Windows\\System32\\calc.exe",
            "c:/Users/x/evil.lnk",
        ] {
            assert!(!is_openable_url(url), "{url}");
        }
    }

    #[test]
    fn refuses_malformed_schemes() {
        for url in [
            "",
            "example.com",
            "/relative/path",
            " javascript:alert(1)",
            "\tjavascript:alert(1)",
            "java\nscript:alert(1)",
            "1http://example.com",
            ":no-scheme",
            "ht tp://example.com",
        ] {
            assert!(!is_openable_url(url), "{url:?}");
        }
    }
}
