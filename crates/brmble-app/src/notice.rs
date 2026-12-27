//! Messages above the page: something is wrong or different, and the program goes on.

use crate::words::Offline;

#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The connection is gone, and the client tries again by itself in this many seconds.
    Reconnecting(Offline, u64),
    /// Voice goes through TCP.
    Tunnel,
    /// The microphone stopped.
    Microphone(Trouble),
    /// The microphone gives nothing but zeros.
    SilentMicrophone,
    /// The microphone belongs to a Bluetooth headset, and nobody agreed to that yet. With its name.
    Bluetooth(String),
    /// The loudspeaker stopped.
    Loudspeaker(Trouble),
    /// We did not get into a channel, or the server refused something else. With the reason.
    Channel(String),
    /// Something was not saved or not read. With what that was.
    Storage(String),
    /// Nobody can compare the certificate of the server with an earlier one.
    FirstVisit,
    /// The program has no engine yet.
    NoSound,
}

/// Why a device does not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    Missing,
    InUse,
    NotAllowed,
    Other(String),
}

/// What a button in a message does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    TryNow,
    UseHeadset,
    ChooseDevice,
    Close,
}

impl Act {
    pub fn text(self) -> &'static str {
        match self {
            Self::TryNow => "Try now",
            Self::UseHeadset => "Use it",
            Self::ChooseDevice => "Choose another",
            Self::Close => "OK",
        }
    }
}

impl Notice {
    /// Part of its id. At most one of each kind is visible.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Reconnecting(..) => "reconnecting",
            Self::Tunnel => "tunnel",
            Self::Microphone(_) => "microphone",
            Self::SilentMicrophone => "silent-microphone",
            Self::Bluetooth(_) => "bluetooth",
            Self::Loudspeaker(_) => "loudspeaker",
            Self::Channel(_) => "channel",
            Self::Storage(_) => "storage",
            Self::FirstVisit => "first-visit",
            Self::NoSound => "no-sound",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Reconnecting(offline, 0) => format!("{}. Connecting again", offline.title()),
            Self::Reconnecting(offline, seconds) => {
                format!("{}. Trying again in {seconds} s", offline.title())
            }
            Self::Tunnel => "Voice takes the slower way (TCP)".into(),
            Self::Microphone(trouble) => {
                format!("Nobody hears you: {}", trouble.text("microphone"))
            }
            Self::SilentMicrophone => {
                "Your microphone gives only silence. Is it switched off?".into()
            }
            Self::Bluetooth(name) => {
                format!("Speaking through {name} makes all sound of that headset worse")
            }
            Self::Loudspeaker(trouble) => {
                format!("You hear nobody: {}", trouble.text("loudspeaker"))
            }
            Self::Channel(reason) | Self::Storage(reason) => reason.clone(),
            Self::FirstVisit => {
                "This is the first time on this server. If its certificate changes \
                                 later, Brmble asks you first"
                    .into()
            }
            Self::NoSound => {
                "This version has no sound yet: nobody hears you, and you hear nobody".into()
            }
        }
    }

    /// The buttons. The first one is `notice-KIND-act`, the second one `notice-KIND-other`.
    pub fn acts(&self) -> &'static [Act] {
        match self {
            Self::Reconnecting(..) => &[Act::TryNow],
            Self::Tunnel => &[],
            Self::Microphone(_) | Self::SilentMicrophone | Self::Loudspeaker(_) => {
                &[Act::ChooseDevice]
            }
            Self::Bluetooth(_) => &[Act::UseHeadset, Act::ChooseDevice],
            Self::Channel(_) | Self::Storage(_) | Self::FirstVisit | Self::NoSound => &[Act::Close],
        }
    }

    /// Whether it says how things are now with the connection or with our voice. Those are the ones
    /// that are wrong if the worker stopped.
    pub fn is_about_now(&self) -> bool {
        match self {
            Self::Reconnecting(..)
            | Self::Tunnel
            | Self::Microphone(_)
            | Self::SilentMicrophone
            | Self::Loudspeaker(_)
            | Self::NoSound => true,
            Self::Bluetooth(_) | Self::Channel(_) | Self::Storage(_) | Self::FirstVisit => false,
        }
    }

    /// Whether something does not work, and not only works in another way.
    pub fn is_trouble(&self) -> bool {
        let fine = matches!(
            self,
            Self::Tunnel | Self::Bluetooth(_) | Self::FirstVisit | Self::NoSound
        );
        !fine
    }
}

impl Trouble {
    fn text(&self, device: &str) -> String {
        match self {
            Self::Missing => format!("there is no {device}"),
            Self::InUse => format!("another program uses the {device} alone"),
            Self::NotAllowed => format!("Windows does not allow the {device} for this program"),
            Self::Other(error) => format!("the {device} does not work ({error})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use brmble_client::{OfflineReason, RejectType};

    use super::*;

    #[test]
    fn a_full_server_does_not_look_like_a_lost_connection() {
        let lost = Offline {
            reason: OfflineReason::ConnectionLost,
            error: None,
        };
        let text = Notice::Reconnecting(lost.clone(), 4).text();
        assert_eq!(text, "The connection was lost. Trying again in 4 s");
        assert_eq!(
            Notice::Reconnecting(lost, 0).text(),
            "The connection was lost. Connecting again"
        );
        let kind = RejectType::ServerFull;
        let full = Offline {
            reason: OfflineReason::Rejected {
                kind,
                reason: String::new(),
            },
            error: None,
        };
        let text = Notice::Reconnecting(full, 30).text();
        assert_eq!(text, "The server is full. Trying again in 30 s");
    }

    #[test]
    fn every_device_trouble_says_what_to_look_for() {
        let texts = [
            Trouble::Missing,
            Trouble::InUse,
            Trouble::NotAllowed,
            Trouble::Other("0x88890004".into()),
        ]
        .map(|trouble| Notice::Microphone(trouble).text());
        assert_eq!(texts[0], "Nobody hears you: there is no microphone");
        assert!(
            texts.iter().all(|text| text.contains("microphone")),
            "{texts:?}"
        );
        assert!(texts[3].contains("0x88890004"));
    }
}
