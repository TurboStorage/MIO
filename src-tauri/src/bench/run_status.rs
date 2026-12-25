//! What a run is doing while no test row is measured: an erase in progress, the wait for a quiet drive. The code that waits is far
//! below the code that owns the event channel, and all of it runs on the run's own thread, so the owner sets a sink for its
//! thread and the waiting code speaks into it. Without a sink nothing happens.

use std::cell::RefCell;
use std::rc::Rc;

/// One status line. `wait` is (seconds left at the earliest, seconds in all) when the end can be named.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub text: String,
    pub wait: Option<(u64, u64)>,
}

type Sink = Rc<dyn Fn(&Status)>;
thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

/// Restores the sink that was there before.
pub struct SinkGuard(Option<Sink>);
impl Drop for SinkGuard {
    fn drop(&mut self) {
        let before = self.0.take();
        SINK.with(|s| *s.borrow_mut() = before);
    }
}

/// Sends this thread's status lines to `f` until the guard is dropped.
pub fn set(f: impl Fn(&Status) + 'static) -> SinkGuard {
    SinkGuard(SINK.with(|s| s.borrow_mut().replace(Rc::new(f))))
}

pub fn say(text: &str) {
    send(&Status { text: text.to_string(), wait: None });
}

pub fn send(status: &Status) {
    // Cloned out first, so a sink may itself set or send.
    let sink = SINK.with(|s| s.borrow().clone());
    if let Some(f) = sink {
        f(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sink_hears_its_thread_only_until_its_guard_drops() {
        let heard = Rc::new(RefCell::new(Vec::new()));
        say("nobody listens");
        {
            let h = heard.clone();
            let _outer = set(move |s| h.borrow_mut().push(s.text.clone()));
            say("one");
            {
                let _inner = set(|_| {});
                say("swallowed");
            }
            std::thread::spawn(|| say("other thread")).join().unwrap();
            say("two");
        }
        say("after");
        assert_eq!(*heard.borrow(), vec!["one", "two"]);
    }
}
