use std::time::Duration;

use crossterm_winapi::{Console, Handle, InputRecord};

use crate::event::{
    sys::windows::{parse::MouseButtonsPressed, poll::WinApiPoll},
    Event,
};

#[cfg(feature = "event-stream")]
use crate::event::sys::Waker;
use crate::event::{
    source::EventSource,
    sys::windows::parse::{handle_key_event, handle_mouse_event},
    timeout::PollTimeout,
    InternalEvent,
};

pub(crate) struct WindowsEventSource {
    console: Console,
    poll: WinApiPoll,
    surrogate_buffer: Option<u16>,
    mouse_buttons_pressed: MouseButtonsPressed,
    /// Records read from the console and not handled yet.
    pending: std::vec::IntoIter<InputRecord>,
}

impl WindowsEventSource {
    /// The next record, or `None` when the console has none. Every call to the console is a round
    /// trip to another process and a paste is two records per character, so all that wait are
    /// taken at once.
    fn next_record(&mut self, timeout: Option<Duration>) -> std::io::Result<Option<InputRecord>> {
        if let Some(record) = self.pending.next() {
            return Ok(Some(record));
        }
        if self.poll.poll(timeout)? == Some(true) {
            self.pending = self.console.read_console_input()?.into_iter();
        }
        Ok(self.pending.next())
    }

    pub(crate) fn new() -> std::io::Result<WindowsEventSource> {
        let console = Console::from(Handle::current_in_handle()?);
        Ok(WindowsEventSource {
            console,

            #[cfg(not(feature = "event-stream"))]
            poll: WinApiPoll::new(),
            #[cfg(feature = "event-stream")]
            poll: WinApiPoll::new()?,

            surrogate_buffer: None,
            mouse_buttons_pressed: MouseButtonsPressed::default(),
            pending: Vec::new().into_iter(),
        })
    }
}

impl EventSource for WindowsEventSource {
    fn try_read(&mut self, timeout: Option<Duration>) -> std::io::Result<Option<InternalEvent>> {
        let poll_timeout = PollTimeout::new(timeout);

        loop {
            if let Some(record) = self.next_record(poll_timeout.leftover())? {
                let event = match record {
                    InputRecord::KeyEvent(record) => handle_key_event(record, &mut self.surrogate_buffer),
                    InputRecord::MouseEvent(record) => {
                        let mouse_event = handle_mouse_event(record, &self.mouse_buttons_pressed);
                        self.mouse_buttons_pressed = MouseButtonsPressed {
                            left: record.button_state.left_button(),
                            right: record.button_state.right_button(),
                            middle: record.button_state.middle_button(),
                        };

                        mouse_event
                    }
                    InputRecord::WindowBufferSizeEvent(record) => {
                        // windows starts counting at 0, unix at 1, add one to replicate unix behaviour.
                        Some(Event::Resize(
                            (record.size.x as i32 + 1) as u16,
                            (record.size.y as i32 + 1) as u16,
                        ))
                    }
                    InputRecord::FocusEvent(record) => {
                        let event = if record.set_focus {
                            Event::FocusGained
                        } else {
                            Event::FocusLost
                        };
                        Some(event)
                    }
                    _ => None,
                };

                if let Some(event) = event {
                    return Ok(Some(InternalEvent::Event(event)));
                }
                // A record that is no event (a key's release) does not use up the wait while
                // more are at hand.
                if self.pending.len() > 0 {
                    continue;
                }
            }

            if poll_timeout.elapsed() {
                return Ok(None);
            }
        }
    }

    #[cfg(feature = "event-stream")]
    fn waker(&self) -> Waker {
        self.poll.waker()
    }
}
