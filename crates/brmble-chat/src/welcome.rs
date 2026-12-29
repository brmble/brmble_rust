//! Where the chat of a Mumble server is. A Brmble server puts that in the welcome text, in a comment.

/// The address of the chat. Always `https`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Api {
    /// Without the brackets of an IPv6 address.
    pub host: String,
    pub port: u16,
    /// What comes before every path, without a `/` at the end. Mostly empty.
    pub path: String,
}

const START: &str = "<!--brmble:{";
/// Longer than any address.
const LONGEST: usize = 2048;

impl Api {
    /// Reads `<!--brmble:{"apiUrl":"https://…"}-->`. Mumble takes double quotes out of its settings, so there can be
    /// single ones.
    ///
    /// `mumble` is the host that the user is connected to. **Another host is refused**: whoever writes the welcome
    /// text could otherwise send the certificate of the user to anybody.
    pub fn from_welcome(welcome: &str, mumble: &str) -> Option<Self> {
        let mut rest = welcome;
        while let Some(start) = rest.find(START) {
            rest = &rest[start + START.len()..];
            let end = rest.find('}').filter(|end| *end <= LONGEST);
            let address = end.and_then(|end| value(&rest[..end]));
            if let Some(api) = address.and_then(Self::parse) {
                return Some(api).filter(|api| api.host.eq_ignore_ascii_case(host(mumble)));
            }
        }
        None
    }

    fn parse(address: &str) -> Option<Self> {
        let scheme = address.get(..8)?;
        let rest = &address[8..];
        if !scheme.eq_ignore_ascii_case("https://") {
            return None;
        }
        let (server, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = if let Some(rest) = server.strip_prefix('[') {
            let (host, port) = rest.split_once(']')?;
            let is_address = host.parse::<std::net::Ipv6Addr>().is_ok();
            (Some(host).filter(|_| is_address)?, port)
        } else {
            let (host, port) = server.split_at(server.find(':').unwrap_or(server.len()));
            let is_name = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.');
            (Some(host).filter(|host| host.bytes().all(is_name))?, port)
        };
        let port = match port.strip_prefix(':') {
            // `parse` also takes a sign.
            Some(port) if port.bytes().all(|byte| byte.is_ascii_digit()) => port.parse().ok()?,
            None if port.is_empty() => 443,
            _ => return None,
        };
        let path = path.trim_end_matches('/');
        let is_plain =
            |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'/');
        let is_whole = !host.is_empty() && port != 0 && path.bytes().all(is_plain);
        is_whole.then(|| Self {
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        })
    }
}

/// The value of `apiUrl`, as the old client finds it.
fn value(fields: &str) -> Option<&str> {
    let quotes = ['"', '\''];
    let (_, rest) = fields.split_once("apiUrl")?;
    let rest = rest.strip_prefix(quotes)?.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix(quotes)?;
    Some(&rest[..rest.find(quotes)?])
}

fn host(mumble: &str) -> &str {
    let inside = mumble
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'));
    inside.unwrap_or(mumble)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn find(address: &str) -> Option<Api> {
        Api::from_welcome(
            &format!("<b>Hi</b><!--brmble:{{\"apiUrl\":\"{address}\"}}-->"),
            "a.example",
        )
    }

    fn api(host: &str, port: u16, path: &str) -> Option<Api> {
        Some(Api {
            host: host.into(),
            port,
            path: path.into(),
        })
    }

    #[test]
    fn it_finds_the_address() {
        assert_eq!(find("https://a.example"), api("a.example", 443, ""));
        assert_eq!(find("HTTPS://A.example:8080/"), api("A.example", 8080, ""));
        assert_eq!(
            find("https://a.example/chat/v1/"),
            api("a.example", 443, "/chat/v1")
        );
        let single = "x<!--brmble:{ 'other':'1', 'apiUrl' : 'https://a.example:1' }-->";
        assert_eq!(
            Api::from_welcome(single, "a.example"),
            api("a.example", 1, "")
        );
        let two = "<!--brmble:{}--><!--brmble:{'apiUrl':'https://[::1]:2'}-->";
        assert_eq!(Api::from_welcome(two, "[::1]"), api("::1", 2, ""));
        assert_eq!(Api::from_welcome(two, "::1"), api("::1", 2, ""));
    }

    #[test]
    fn it_refuses_everything_else() {
        for address in [
            "",
            "http://a.example",
            "https://b.example",
            "https://a.example.b.example",
            "https://a.example@b.example",
            "https://b.example/a.example",
            "https://a.example:0",
            "https://a.example:+1",
            "https://a.example:65536",
            "https://a.example:",
            "https://a.example/../x",
            "https://a.example/?x=1",
            "https://a.example\\b",
            "https://a.example#b",
            "https://[a.example]",
            "https://é.example",
        ] {
            assert_eq!(find(address), None, "{address}");
        }
        assert_eq!(Api::from_welcome("Welcome", "a.example"), None);
        assert_eq!(
            Api::from_welcome("<!--brmble:{'apiUrl':'https://a.example'", "a.example"),
            None
        );
    }

    proptest! {
        #[test]
        fn it_never_panics(parts in prop::collection::vec(prop_oneof![
            Just("<!--brmble:{".to_owned()), Just("apiUrl".into()), Just("'".into()), Just(":".into()),
            Just("https://".into()), Just("[::1]".into()), Just("}-->".into()), any::<String>(),
        ], 0..12)) {
            let welcome = parts.concat();
            if let Some(api) = Api::from_welcome(&welcome, "::1") {
                prop_assert_eq!(api.host, "::1");
            }
        }
    }
}
