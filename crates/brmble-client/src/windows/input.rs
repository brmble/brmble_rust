//! The state of keys and mouse buttons.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_LBUTTON, VK_RBUTTON, VK_RETURN, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

use crate::input::Input;

/// If Windows does not tell, for example while a window with higher rights is in front, this says up.
/// That is the safe answer: the microphone closes.
pub fn is_down(input: Input) -> bool {
    // SAFETY: both calls take and give numbers only.
    let state = unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        GetAsyncKeyState(i32::from(key(input, swapped)))
    };
    // The highest bit. The lowest one says that it was pressed since somebody asked last.
    state < 0
}

/// `GetAsyncKeyState` knows the buttons of the device, and does not care if somebody swapped them.
fn key(input: Input, swapped: bool) -> VIRTUAL_KEY {
    match (input, swapped) {
        (Input::MouseButton, false) => VK_LBUTTON,
        (Input::MouseButton, true) => VK_RBUTTON,
        (Input::Space, _) => VK_SPACE,
        (Input::Enter, _) => VK_RETURN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapped_buttons_are_swapped_back() {
        assert_eq!(key(Input::MouseButton, false), VK_LBUTTON);
        assert_eq!(key(Input::MouseButton, true), VK_RBUTTON);
        assert_eq!(key(Input::Space, true), key(Input::Space, false));
        // Nobody knows what is down while this runs, so there is nothing more to require.
        is_down(Input::MouseButton);
    }
}
