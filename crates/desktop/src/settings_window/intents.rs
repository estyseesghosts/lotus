//! A pane-owned queue of requests to its window.
//!
//! A pane owns its state, so a control callback cannot mutate the window
//! directly. It pushes an intent instead; the window drains the queue at the
//! start of the next frame and applies it. Pushing wakes the window so that
//! frame happens.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::App;

pub(super) struct Intents<I> {
    items: Rc<RefCell<Vec<I>>>,
    wake: Rc<dyn Fn(&mut App)>,
}

impl<I> Clone for Intents<I> {
    fn clone(&self) -> Self {
        Self {
            items: self.items.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl<I> Default for Intents<I> {
    fn default() -> Self {
        Self {
            items: Rc::default(),
            wake: Rc::new(|_| {}),
        }
    }
}

impl<I> Intents<I> {
    pub(super) fn new(wake: Rc<dyn Fn(&mut App)>) -> Self {
        Self {
            items: Rc::default(),
            wake,
        }
    }

    pub(super) fn send(&self, intent: I, cx: &mut App) {
        self.items.borrow_mut().push(intent);
        (self.wake)(cx);
    }

    pub(super) fn drain(&self) -> Vec<I> {
        std::mem::take(&mut self.items.borrow_mut())
    }

    pub(super) fn wake(&self, cx: &mut App) {
        (self.wake)(cx);
    }
}
