//! Host of the browser URL when the address bar is readable (`docs/06-SAFETY.md` §3
//! `when.url_host_regex`).
//!
//! The UI Automation tree exposes the address bar as an edit control: Chromium browsers use
//! automation id `addressEditBox`, Firefox uses `urlbar-input`, and accessible names are
//! localized ("Address and search bar", "Adres ve arama çubuğu", …). Its value is the URL
//! or the host shown in the bar.

use skynet_core::obs::{UiNode, UiTree};

/// Automation ids browsers use for the address bar (lowercase).
const ADDRESS_IDS: &[&str] = &["addresseditbox", "omnibox-input", "urlbar-input"];

/// Whole accessible names of address bars seen across locales (lowercase).
const ADDRESS_NAMES: &[&str] = &[
    "address bar",
    "address and search bar",
    "search or enter web address",
    "search or enter address",
    "enter web address",
    "enter address",
    "adres çubuğu",
    "adres ve arama çubuğu",
    "adres veya web adresi girin",
    "adres veya web adresi",
    "adres girin",
];

/// Non-network schemes that can appear in the bar without `//`; they have no host.
const LOCAL_SCHEMES: &[&str] = &[
    "about:",
    "blob:",
    "brave:",
    "chrome:",
    "data:",
    "devtools:",
    "edge:",
    "file:",
    "javascript:",
    "mailto:",
    "opera:",
    "view-source:",
    "vivaldi:",
];

/// Host of the browser address bar in `tree`, lowercased, when the bar is present and
/// shows a network URL (`https://example.com/x` or `example.com/x`).
///
/// Password fields are never read, and search queries in the bar (`kedi nedir`) yield
/// `None` because they are not a host.
#[must_use]
pub fn url_host(tree: &UiTree) -> Option<String> {
    tree.nodes
        .iter()
        .filter(|node| is_address_bar(node))
        .find_map(|node| node.value.as_deref().and_then(host_from_address_bar))
}

fn is_address_bar(node: &UiNode) -> bool {
    node.value.is_some() && is_address_field(node)
}

/// A browser's address bar, whether or not its value was read.
pub(crate) fn is_address_field(node: &UiNode) -> bool {
    if node.control_type != "edit" || node.is_password {
        return false;
    }
    let id = node.automation_id.trim().to_lowercase();
    let class = node.class_name.trim().to_lowercase();
    if ADDRESS_IDS.contains(&id.as_str())
        || id.contains("omnibox")
        || id.contains("urlbar")
        || class.contains("omnibox")
    {
        return true;
    }
    let name = node.name.trim().to_lowercase();
    ADDRESS_NAMES.contains(&name.as_str())
        || name.contains("or enter address")
        || name.contains("or enter web address")
        || name.contains("or type web address")
        || name.contains("ve arama çubuğu")
        || name.contains("adres girin")
        || name.contains("web adresi girin")
        || name.contains("web adresi yazın")
}

/// Extracts the host from an address-bar value: a full URL or the scheme-less text a
/// browser displays (`example.com/path`, `localhost:3000`, `[::1]:8080`).
fn host_from_address_bar(text: &str) -> Option<String> {
    let raw = text.trim();
    if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (has_scheme, rest) = match raw.split_once("://") {
        Some((scheme, after))
            if !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) =>
        {
            if !matches!(
                scheme.to_ascii_lowercase().as_str(),
                "http" | "https" | "ftp"
            ) {
                return None;
            }
            (true, after)
        }
        _ => {
            let lower = raw.to_ascii_lowercase();
            if LOCAL_SCHEMES.iter().any(|prefix| lower.starts_with(prefix)) {
                return None;
            }
            (false, raw)
        }
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return None;
    }
    let host_port = authority
        .rfind('@')
        .map_or(authority, |at| &authority[at + 1..]);
    let (host, had_port, ipv6) = split_host_port(host_port)?;
    let host = host.trim_end_matches('.');
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if ipv6 {
        let valid = host.contains(':')
            && host
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
        if !valid {
            return None;
        }
    } else {
        let valid = host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'));
        if !valid || host.starts_with('.') {
            return None;
        }
    }
    if !has_scheme {
        let has_path = rest[authority_end..].starts_with('/');
        let looks_like_host = host.contains('.')
            || (ipv6 && host.contains(':'))
            || host.eq_ignore_ascii_case("localhost")
            || had_port
            || has_path;
        if !looks_like_host {
            return None;
        }
    }
    Some(host.to_lowercase())
}

/// Splits `host[:port]` or `[ipv6][:port]`; returns `(host, had_port, was_bracketed)`.
fn split_host_port(host_port: &str) -> Option<(&str, bool, bool)> {
    if let Some(rest) = host_port.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let tail = &rest[close + 1..];
        if tail.is_empty() {
            return Some((host, false, true));
        }
        let port = tail.strip_prefix(':')?;
        return valid_port(port).then_some((host, true, true));
    }
    if let Some((host, port)) = host_port.rsplit_once(':') {
        return valid_port(port).then_some((host, true, false));
    }
    Some((host_port, false, false))
}

fn valid_port(port: &str) -> bool {
    !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::ElRef;
    use skynet_core::obs::UiNode;

    fn edit(id: &str, name: &str, value: &str) -> UiNode {
        let mut node = UiNode::new(ElRef::new(1).unwrap(), "edit", name);
        node.automation_id = id.to_owned();
        node.value = Some(value.to_owned());
        node
    }

    fn make_tree(nodes: Vec<UiNode>) -> UiTree {
        UiTree {
            nodes,
            focus: None,
            window_title: "Window".to_owned(),
            process_name: "chrome.exe".to_owned(),
            pid: 1,
            hwnd: 1,
        }
    }

    #[test]
    fn hosts_come_from_full_and_display_urls() {
        for (text, host) in [
            ("https://example.com/path?q=1#x", Some("example.com")),
            ("HTTP://EXAMPLE.COM", Some("example.com")),
            ("example.com/path", Some("example.com")),
            ("www.example.com?q=1", Some("www.example.com")),
            ("https://user:pass@example.com:8443/x", Some("example.com")),
            ("example.com:8080/a", Some("example.com")),
            ("localhost:3000", Some("localhost")),
            ("http://localhost/x", Some("localhost")),
            ("http://[::1]:3000/", Some("::1")),
            (
                "https://sub.domain.example.co.uk.",
                Some("sub.domain.example.co.uk"),
            ),
            ("https://intranet", Some("intranet")),
            ("intranet/page", Some("intranet")),
            (
                "example.com/redirect?to=https://other.example",
                Some("example.com"),
            ),
        ] {
            assert_eq!(host_from_address_bar(text).as_deref(), host, "{text}");
        }
    }

    #[test]
    fn searches_and_local_pages_have_no_host() {
        for text in [
            "kedi nedir",
            "kedi",
            "",
            "about:blank",
            "chrome://settings",
            "edge://flags",
            "file:///C:/Users/x",
            "javascript:alert(1)",
            "view-source:https://example.com",
            "https://",
            "example.com:abc",
            "https://example.com:99999",
            "https://exa mple.com",
        ] {
            assert_eq!(host_from_address_bar(text), None, "{text}");
        }
    }

    #[test]
    fn url_host_reads_the_address_bar_and_skips_password_fields() {
        let mut password = edit(
            "addressEditBox",
            "Address and search bar",
            "https://bank.example/",
        );
        password.is_password = true;
        let tree = make_tree(vec![
            edit("", "Search", "https://not-the-bar.example"),
            password,
            edit(
                "addressEditBox",
                "Address and search bar",
                "https://bank.example/transfer",
            ),
        ]);
        assert_eq!(url_host(&tree).as_deref(), Some("bank.example"));
    }

    #[test]
    fn url_host_accepts_firefox_ids_and_localized_names() {
        let tree = make_tree(vec![edit(
            "urlbar-input",
            "Google ile arayın veya adres girin",
            "https://example.org/a",
        )]);
        assert_eq!(url_host(&tree).as_deref(), Some("example.org"));
        let tree = make_tree(vec![edit("", "Adres ve arama çubuğu", "example.org/x")]);
        assert_eq!(url_host(&tree).as_deref(), Some("example.org"));
        let tree = make_tree(vec![edit(
            "",
            "Search or enter web address",
            "https://edge.example",
        )]);
        assert_eq!(url_host(&tree).as_deref(), Some("edge.example"));
    }

    #[test]
    fn url_host_is_none_when_the_bar_holds_a_search_or_is_absent() {
        let tree = make_tree(vec![edit(
            "addressEditBox",
            "Address and search bar",
            "kedi nedir",
        )]);
        assert_eq!(url_host(&tree), None);
        let tree = make_tree(vec![edit("searchBox", "Search", "https://example.com")]);
        assert_eq!(url_host(&tree), None);
        let mut tree = make_tree(vec![edit(
            "addressEditBox",
            "Address and search bar",
            "https://example.com",
        )]);
        tree.nodes[0].control_type = "button".to_owned();
        assert_eq!(url_host(&tree), None);
    }
}
