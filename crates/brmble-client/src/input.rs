//! Whether something that holds the microphone open is still down.
//!
//! A window hears that a button goes up only if nothing takes that message away, and then the
//! microphone would stay open. So whoever holds it open also asks for the real state.

/// What a person can hold to talk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// The main button of the mouse: the right one if somebody swapped them.
    MouseButton,
    Space,
    Enter,
}

/// `None` on a system where nobody can say. A touch screen or another program can press a button of a
/// window without this knowing, so only believe "up" after it said "down".
pub fn is_down(input: Input) -> Option<bool> {
    #[cfg(windows)]
    return Some(crate::windows::input::is_down(input));
    #[cfg(not(windows))]
    {
        let _ = input;
        None
    }
}
