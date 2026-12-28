//! The codes, one for each measurement, and the two files that have them.
//!
//! A code is never printed by accident: neither [`Secret`] nor [`Code`] shows it with `{:?}`, and no error quotes the
//! line that it is about.

use std::fmt;

use ring::rand::{SecureRandom, SystemRandom};

/// So many codes at most, for one start of the server.
pub const CODES: usize = 8;

/// 128 random bits.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; 16]);

impl Secret {
    pub fn of(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; 16] {
        &self.0
    }

    fn parse(text: &str) -> Option<Self> {
        if text.len() != 32 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let number = u128::from_str_radix(text, 16).ok()?;
        Some(Self(number.to_be_bytes()))
    }

    /// As it is in a file.
    fn written(&self) -> String {
        format!("{:032x}", u128::from_be_bytes(self.0))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// A secret with its number. The number goes along in every packet and into the files with numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub number: u8,
    pub secret: Secret,
}

/// What is wrong with a file, without what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFile(String);

impl fmt::Display for BadFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadFile {}

/// Random bytes of the system.
pub fn random<const N: usize>() -> Result<[u8; N], BadFile> {
    let mut bytes = [0; N];
    let random = SystemRandom::new().fill(&mut bytes);
    random.map_err(|_| BadFile("this system gives no random numbers".into()))?;
    Ok(bytes)
}

/// New codes, as the file for the server: a line with a number and a secret for each.
pub fn new_codes(count: usize) -> Result<String, BadFile> {
    if !(1..=CODES).contains(&count) {
        return Err(BadFile(format!("between 1 and {CODES} codes")));
    }
    let mut file = String::new();
    for number in 0..count {
        let secret = Secret(random()?);
        file += &format!("code {number} {}\n", secret.written());
    }
    Ok(file)
}

fn words(file: &str) -> impl Iterator<Item = (usize, Vec<&str>)> {
    // Some editors for Windows put this mark in front.
    let file = file.strip_prefix('\u{feff}').unwrap_or(file);
    let lines = file
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default());
    let lines = lines.map(|line| line.split_whitespace().collect::<Vec<_>>());
    (1..).zip(lines).filter(|(_, words)| !words.is_empty())
}

fn code(number: &str, secret: &str) -> Option<Code> {
    let number = number.parse().ok()?;
    let secret = Secret::parse(secret)?;
    (usize::from(number) < CODES).then_some(Code { number, secret })
}

/// Reads the file of the server.
pub fn read_codes(file: &str) -> Result<Vec<Code>, BadFile> {
    let mut codes: Vec<Code> = Vec::new();
    for (line, words) in words(file) {
        let code = match words[..] {
            ["code", number, secret] => code(number, secret),
            _ => None,
        };
        let code = code.ok_or_else(|| BadFile(format!("line {line} is not a code")))?;
        let is_double = |other: &Code| other.number == code.number || other.secret == code.secret;
        if codes.iter().any(is_double) {
            return Err(BadFile(format!(
                "line {line} is a code that was there before"
            )));
        }
        codes.push(code);
    }
    if codes.is_empty() {
        return Err(BadFile("there are no codes in it".into()));
    }
    Ok(codes)
}

/// What a client needs: the server as `name:port`, and one code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub server: String,
    pub code: Code,
}

/// Reads the file that comes with the client: a line `server NAME:PORT` and a line `code NUMBER SECRET`.
pub fn read_target(file: &str) -> Result<Target, BadFile> {
    let (mut server, mut found) = (None, None);
    for (line, words) in words(file) {
        let is_new = match words[..] {
            ["server", name] => server.replace(name.to_owned()).is_none(),
            ["code", number, secret] => {
                let code = code(number, secret);
                let code = code.ok_or_else(|| BadFile(format!("line {line} is not a code")))?;
                found.replace(code).is_none()
            }
            _ => false,
        };
        if !is_new {
            return Err(BadFile(format!("line {line} does not belong there")));
        }
    }
    match (server, found) {
        (Some(server), Some(code)) => Ok(Target { server, code }),
        _ => Err(BadFile(
            "it needs a line with the server and one with the code".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "00112233445566778899aabbccddeeff";
    const TWO: &str = "ffeeddccbbaa99887766554433221100";

    #[test]
    fn new_codes_can_be_read_and_are_all_different() {
        let codes = read_codes(&new_codes(CODES).unwrap()).unwrap();
        let numbers: Vec<u8> = codes.iter().map(|code| code.number).collect();
        assert_eq!(numbers, [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_ne!(new_codes(1).unwrap(), new_codes(1).unwrap());
        assert!(new_codes(0).is_err() && new_codes(9).is_err());
    }

    #[test]
    fn a_bad_file_is_refused_without_showing_the_code() {
        let double = format!("code 1 {ONE}\ncode 1 {TWO}");
        let same = format!("code 1 {ONE}\ncode 2 {ONE}");
        let other = [
            String::new(),
            "# nothing".into(),
            format!("code 8 {ONE}"),
            format!("code -1 {ONE}"),
            format!("code 1 {ONE}0"),
            format!("code 1 +{}", &ONE[1..]),
            format!("code 1 {ONE} more"),
            format!("1 {ONE}"),
            double,
            same,
        ];
        for file in other {
            let error = read_codes(&file).unwrap_err().to_string();
            assert!(!error.contains(&ONE[1..9]), "{error}");
        }
        let codes = read_codes(&format!("# for tonight\n\ncode 1 {ONE} # friend\n")).unwrap();
        assert_eq!(codes[0].secret.bytes()[1], 0x11);
        assert!(!format!("{codes:?}").contains("11"));
    }

    #[test]
    fn a_client_needs_a_server_and_one_code() {
        let good = format!("server 127.0.0.1:9\r\ncode 5 {TWO}\r\n");
        let target = read_target(&good).unwrap();
        assert_eq!((&target.server[..], target.code.number), ("127.0.0.1:9", 5));
        assert_eq!(read_target(&format!("\u{feff}{good}")), Ok(target));
        for file in [
            "server 127.0.0.1:9".to_owned(),
            format!("code 5 {TWO}"),
            format!("{good}{good}"),
            format!("{good}port 5"),
        ] {
            assert!(read_target(&file).is_err(), "{file}");
        }
    }
}
