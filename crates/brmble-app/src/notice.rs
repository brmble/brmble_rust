//! Messages above the page: something is wrong or different, and the program goes on.

use brmble_client::Fingerprint;

use crate::key::KeyTrouble;
use crate::words::{Offline, fingerprint};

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
    /// The microphone would be this Bluetooth headset, and nobody agreed to that yet.
    Bluetooth { id: String, name: String },
    /// The loudspeaker stopped.
    Loudspeaker(Trouble),
    /// The talk key does not work, or it is still read although nobody wants that.
    TalkKey(KeyTrouble),
    /// The settings had a talk key that this version cannot hear, so there is none now.
    KeyForgotten,
    /// We did not get into a channel, or the server refused something else. With the reason.
    Channel(String),
    /// The chat of the server does not work, and voice does.
    Chat(ChatTrouble),
    /// Something was not saved or not read. With what that was.
    Storage(String),
    /// Nobody can compare the certificate of the server with an earlier one.
    FirstVisit,
    /// There is a new version of Brmble, or there was one.
    Update(News),
}

/// What the user hears about a new version. The versions are as in `0.1.0-test.15`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    There {
        new: String,
        ours: String,
        can: Can,
    },
    /// It comes in, so many megabytes.
    Loads {
        new: String,
        done: u64,
        all: u64,
    },
    /// It is on the disk.
    Ready {
        new: String,
    },
    OtherCopy,
    Failed {
        reason: String,
        ours: String,
    },
    /// It did not start, so this is the old version again.
    CameBack {
        new: String,
        ours: String,
    },
    /// As before, but nobody could put the old version back in its place in this folder.
    LeftBehind(String),
}

/// Whether the user can have the new version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Can {
    Now,
    AfterTheCall,
    /// Not from here: we may not write in our folder.
    Never,
}

/// Why the chat of the server does not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTrouble {
    /// It is tried again and again.
    NoAnswer,
    /// It has this certificate now, and had another one before.
    Certificate(Fingerprint),
    /// It does not know who we are.
    NotKnown,
    NameTaken,
    Refused,
    /// It gave us another account, and a new chat began.
    OtherAccount,
    /// It did that again, so there is no chat until the next connection.
    ManyAccounts,
    /// It is our own fault.
    Broken,
}

/// Why a device does not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// There is none at all.
    Missing,
    /// The one with this name was chosen, and it is not here.
    Gone(String),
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
    TryKey,
    ChooseKey,
    TryChat,
    TrustChat,
    Close,
    /// Gets the new version.
    Update,
    UpdateAgain,
    /// Closes the window, and the new version opens another one.
    Restart,
    OpenPage,
    /// As [`Close`](Self::Close), for something that comes back.
    Later,
}

impl Act {
    pub fn text(self) -> &'static str {
        match self {
            Self::TryNow => "Try now",
            Self::UseHeadset => "Use it",
            Self::ChooseDevice => "Choose another",
            Self::TryKey => "Try again",
            Self::ChooseKey => "Choose a key",
            Self::TryChat => "Try again",
            Self::TrustChat => "Trust it",
            Self::Close => "OK",
            Self::Update => "Update",
            Self::UpdateAgain => "Try again",
            Self::Restart => "Restart",
            Self::OpenPage => "Open the page",
            Self::Later => "Later",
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
            Self::Bluetooth { .. } => "bluetooth",
            Self::Loudspeaker(_) => "loudspeaker",
            Self::TalkKey(_) => "talk-key",
            Self::KeyForgotten => "key-forgotten",
            Self::Channel(_) => "channel",
            Self::Chat(_) => "chat",
            Self::Storage(_) => "storage",
            Self::FirstVisit => "first-visit",
            Self::Update(_) => "update",
        }
    }

    /// What makes it another message than the one before, also where the text is the same.
    pub fn about(&self) -> String {
        match self {
            Self::Bluetooth { id, .. } => id.clone(),
            _ => self.text(),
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
            Self::Bluetooth { name, .. } => {
                format!("Speaking through {name} makes all sound of that headset worse")
            }
            Self::Loudspeaker(trouble) => {
                format!("You hear nobody: {}", trouble.text("loudspeaker"))
            }
            Self::TalkKey(trouble) => trouble.text(),
            Self::KeyForgotten => {
                "You have no talk key any more: Brmble cannot hear the one from before".into()
            }
            Self::Chat(trouble) => trouble.text(),
            Self::Channel(reason) | Self::Storage(reason) => reason.clone(),
            Self::FirstVisit => {
                "This is the first time on this server. If its certificate changes \
                                 later, Brmble asks you first"
                    .into()
            }
            Self::Update(news) => news.text(),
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
            Self::Bluetooth { .. } => &[Act::UseHeadset, Act::ChooseDevice],
            Self::TalkKey(_) => &[Act::TryKey],
            Self::KeyForgotten => &[Act::ChooseKey, Act::Close],
            Self::Chat(ChatTrouble::Certificate(_)) => &[Act::TrustChat, Act::Close],
            Self::Chat(
                ChatTrouble::OtherAccount | ChatTrouble::ManyAccounts | ChatTrouble::Broken,
            ) => &[Act::Close],
            Self::Chat(_) => &[Act::TryChat, Act::Close],
            Self::Channel(_) | Self::Storage(_) | Self::FirstVisit => &[Act::Close],
            Self::Update(news) => news.acts(),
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
            | Self::TalkKey(_) => true,
            Self::Bluetooth { .. }
            | Self::KeyForgotten
            | Self::Channel(_)
            | Self::Chat(_)
            | Self::Storage(_)
            | Self::FirstVisit
            | Self::Update(_) => false,
        }
    }

    /// Whether something does not work, and not only works in another way.
    pub fn is_trouble(&self) -> bool {
        let fine = matches!(
            self,
            Self::Tunnel
                | Self::Bluetooth { .. }
                | Self::FirstVisit
                | Self::Update(News::There { .. } | News::Loads { .. } | News::Ready { .. })
        );
        !fine
    }
}

impl ChatTrouble {
    fn text(self) -> String {
        match self {
            Self::NoAnswer => {
                "The chat of the server does not answer. What you see of it can be old".into()
            }
            Self::Certificate(new) => format!(
                "The chat of this server has another certificate than before, so it stands still. Voice goes on. Trust \
                 it only if whoever runs the server says that this is right: {}",
                fingerprint(&new.0)
            ),
            Self::NotKnown => {
                "The chat of this server does not know you, so older messages are not here".into()
            }
            Self::NameTaken => {
                "Somebody else has your name in the chat of this server, so older messages are not here"
                    .into()
            }
            Self::Refused => "The chat of the server does not let you in any more".into(),
            Self::OtherAccount => {
                "The server gave you another account in the chat, so it begins anew. What you wrote and did not arrive \
                 is not sent"
                    .into()
            }
            Self::ManyAccounts => {
                "The server gave you another account in the chat again, so the chat stopped until you connect again. \
                 What you wrote and did not arrive is not sent"
                    .into()
            }
            Self::Broken => {
                "The chat stopped because of a fault in Brmble. Connect again to have it back"
                    .into()
            }
        }
    }
}

impl News {
    fn text(&self) -> String {
        match self {
            Self::There { new, ours, can } => match can {
                Can::Now => format!("Brmble {new} is there. You have {ours}"),
                Can::AfterTheCall => {
                    format!("Brmble {new} is there. You can update after you leave")
                }
                Can::Never => {
                    format!("Brmble {new} is there, but Brmble cannot write in its own folder")
                }
            },
            Self::Loads { new, done, all } => {
                format!("Downloading Brmble {new}: {done} of {all} MB")
            }
            Self::Ready { new } => {
                format!("Brmble {new} is ready. Brmble closes and opens again")
            }
            Self::OtherCopy => "Another copy of Brmble runs. Close it first".into(),
            Self::Failed { reason, ours } => {
                format!("The update did not work: {reason}. You still have {ours}")
            }
            Self::CameBack { new, ours } => {
                format!("Brmble {new} did not start here. You have {ours} again")
            }
            Self::LeftBehind(folder) => format!(
                "An update went wrong. Close Brmble, and in the folder {folder} move the file old.exe from \
                 \"Brmble update\" to the place of Brmble.exe"
            ),
        }
    }

    fn acts(&self) -> &'static [Act] {
        match self {
            Self::There { can, .. } => match can {
                Can::Now => &[Act::Update, Act::Later],
                Can::AfterTheCall => &[],
                Can::Never => &[Act::OpenPage, Act::Later],
            },
            Self::Loads { .. } | Self::LeftBehind(_) => &[],
            Self::Ready { .. } => &[Act::Restart, Act::Later],
            Self::OtherCopy => &[Act::UpdateAgain, Act::Later],
            Self::Failed { .. } => &[Act::UpdateAgain, Act::OpenPage],
            Self::CameBack { .. } => &[Act::Close],
        }
    }
}

impl Trouble {
    fn text(&self, device: &str) -> String {
        match self {
            Self::Missing => format!("there is no {device}"),
            Self::Gone(name) => format!("the {device} {name} is not connected"),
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
            Trouble::Gone("Desk".into()),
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
        assert_eq!(
            texts[1],
            "Nobody hears you: the microphone Desk is not connected"
        );
        assert!(texts[4].contains("0x88890004"));
    }
}
