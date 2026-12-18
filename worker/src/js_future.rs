use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = "
export function attach_promise(promise, slot, on_settle) {
    promise.then(
        (v) => on_settle(slot, true, v),
        (e) => on_settle(slot, false, e)
    );
}
")]
extern "C" {
    fn attach_promise(promise: &JsValue, slot: u32, on_settle: &JsValue);
}

enum SlotEntry<T, E> {
    /// Available for reuse; points to the next free slot index (intrusive free-list).
    Free { next_free: Option<usize> },
    /// Promise is in flight and a `JsFuture` owns this slot.
    Pending { waker: Option<Waker> },
    /// Promise settled before the owning `JsFuture` polled the result.
    Ready { result: Result<T, E> },
    /// `JsFuture` was dropped before the promise settled.
    /// The slot must remain reserved until `on_settle` runs and recycles it.
    Abandoned,
}

enum SettleOutcome<T, E> {
    /// Wake the waiting task (if one was registered).
    Wake(Option<Waker>),
    /// Slot was abandoned before settlement; drop the settled value outside the borrow.
    DropResult(Result<T, E>),
}

enum DropOutcome<T, E> {
    /// Future was dropped while still pending; drop any stored waker outside the borrow.
    Abandoned(Option<Waker>),
    /// Future was dropped after settlement; drop the settled result outside the borrow.
    Freed(Result<T, E>),
}

struct SlotTable<T, E> {
    slots: Vec<SlotEntry<T, E>>,
    free_head: Option<usize>,
}

impl<T, E> SlotTable<T, E> {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_head: None,
        }
    }

    fn allocate(&mut self) -> u32 {
        if let Some(idx) = self.free_head {
            let prev = std::mem::replace(&mut self.slots[idx], SlotEntry::Pending { waker: None });
            match prev {
                SlotEntry::Free { next_free } => {
                    self.free_head = next_free;
                }
                _ => unreachable!("free-list pointed to non-free JsFuture slot {idx}"),
            }
            idx as u32
        } else {
            let idx = self.slots.len();
            let slot = u32::try_from(idx).expect("too many concurrent JsFuture slots");
            self.slots.push(SlotEntry::Pending { waker: None });
            slot
        }
    }

    fn free_slot(&mut self, idx: usize) {
        self.slots[idx] = SlotEntry::Free {
            next_free: self.free_head,
        };
        self.free_head = Some(idx);
    }

    fn settle(&mut self, slot: u32, result: Result<T, E>) -> SettleOutcome<T, E> {
        let idx = slot as usize;
        match self.slots.get_mut(idx) {
            Some(entry @ SlotEntry::Pending { .. }) => {
                let prev = std::mem::replace(entry, SlotEntry::Ready { result });
                match prev {
                    SlotEntry::Pending { waker } => SettleOutcome::Wake(waker),
                    _ => unreachable!(),
                }
            }
            Some(SlotEntry::Abandoned) => {
                self.free_slot(idx);
                SettleOutcome::DropResult(result)
            }
            _ => {
                debug_assert!(
                    false,
                    "JsFuture::settle called on slot {slot} in unexpected state"
                );
                SettleOutcome::DropResult(result)
            }
        }
    }

    fn poll(&mut self, slot: u32, cx: &mut Context<'_>) -> (Poll<Result<T, E>>, Option<Waker>) {
        let idx = slot as usize;
        match self.slots.get_mut(idx) {
            Some(SlotEntry::Pending { waker }) => {
                let old_waker = match waker {
                    Some(existing) if existing.will_wake(cx.waker()) => None,
                    slot_waker => slot_waker.replace(cx.waker().clone()),
                };
                (Poll::Pending, old_waker)
            }
            Some(entry @ SlotEntry::Ready { .. }) => {
                let prev = std::mem::replace(
                    entry,
                    SlotEntry::Free {
                        next_free: self.free_head,
                    },
                );
                self.free_head = Some(idx);
                match prev {
                    SlotEntry::Ready { result } => (Poll::Ready(result), None),
                    _ => unreachable!(),
                }
            }
            _ => unreachable!("JsFuture::poll called on slot {slot} in invalid state"),
        }
    }

    fn drop_slot(&mut self, slot: u32) -> DropOutcome<T, E> {
        let idx = slot as usize;
        match self.slots.get_mut(idx) {
            Some(entry @ SlotEntry::Pending { .. }) => {
                let prev = std::mem::replace(entry, SlotEntry::Abandoned);
                match prev {
                    SlotEntry::Pending { waker } => DropOutcome::Abandoned(waker),
                    _ => unreachable!(),
                }
            }
            Some(entry @ SlotEntry::Ready { .. }) => {
                let prev = std::mem::replace(
                    entry,
                    SlotEntry::Free {
                        next_free: self.free_head,
                    },
                );
                self.free_head = Some(idx);
                match prev {
                    SlotEntry::Ready { result } => DropOutcome::Freed(result),
                    _ => unreachable!(),
                }
            }
            _ => unreachable!("JsFuture::drop called on slot {slot} in invalid state"),
        }
    }
}

thread_local! {
    static SLOTS: RefCell<SlotTable<JsValue, JsValue>> = const { RefCell::new(SlotTable::new()) };
    static ON_SETTLE: Closure<dyn Fn(u32, bool, JsValue)> = Closure::new(on_settle);
}

fn on_settle(slot: u32, ok: bool, value: JsValue) {
    let result = if ok { Ok(value) } else { Err(value) };
    // Never hold the RefCell borrow across `waker.wake()` or value drop.
    let outcome = SLOTS.with(|slots| slots.borrow_mut().settle(slot, result));
    match outcome {
        SettleOutcome::Wake(Some(waker)) => waker.wake(),
        SettleOutcome::Wake(None) => {}
        SettleOutcome::DropResult(res) => drop(res),
    }
}

/// A zero-per-await-closure `Future` backed by a JavaScript `Promise`.
///
/// Unlike `js_sys::futures::JsFuture` / `wasm_bindgen_futures::JsFuture`, which
/// allocates an `Rc<RefCell<_>>`, two `wasm_bindgen::Closure`s, and two
/// `FinalizationRegistry` registrations on every await, this type multiplexes all
/// in-flight promises through a single lazily-initialized static callback and an
/// intrusive free-list slot table.
pub(crate) struct JsFuture {
    slot: Option<u32>,
    // `SLOTS` is thread-local; prevent `JsFuture` from being `Send` or `Sync`
    // while keeping it `Unpin` and `UnwindSafe`.
    _marker: PhantomData<*const ()>,
}

impl fmt::Debug for JsFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsFuture")
            .field("slot", &self.slot)
            .finish()
    }
}

impl<T, E> From<js_sys::Promise<T, E>> for JsFuture {
    fn from(promise: js_sys::Promise<T, E>) -> Self {
        let slot = SLOTS.with(|slots| slots.borrow_mut().allocate());
        let fut = Self {
            slot: Some(slot),
            _marker: PhantomData,
        };
        ON_SETTLE.with(|on_settle| {
            attach_promise(promise.as_ref(), slot, on_settle.as_ref());
        });
        fut
    }
}

impl Future for JsFuture {
    type Output = Result<JsValue, JsValue>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Some(slot) = self.slot else {
            return Poll::Pending;
        };

        let (poll, old_waker) = SLOTS.with(|slots| slots.borrow_mut().poll(slot, cx));
        drop(old_waker);

        if poll.is_ready() {
            self.slot = None;
        }
        poll
    }
}

impl Drop for JsFuture {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            if let Ok(outcome) = SLOTS.try_with(|slots| slots.borrow_mut().drop_slot(slot)) {
                match outcome {
                    DropOutcome::Abandoned(waker) => drop(waker),
                    DropOutcome::Freed(result) => drop(result),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::task::Wake;

    struct CountingWaker {
        wakes: AtomicUsize,
    }

    impl CountingWaker {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                wakes: AtomicUsize::new(0),
            })
        }

        fn count(&self) -> usize {
            self.wakes.load(Ordering::SeqCst)
        }
    }

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[derive(Debug)]
    struct DropCounter {
        id: usize,
        drops: Rc<Cell<usize>>,
    }

    impl DropCounter {
        fn new(id: usize, drops: Rc<Cell<usize>>) -> Self {
            Self { id, drops }
        }
    }

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    #[test]
    fn normal_pending_settle_ready_ok_and_err() {
        let mut table = SlotTable::<i32, &'static str>::new();

        // Ok path
        let slot = table.allocate();
        assert_eq!(slot, 0);

        let waker_state = CountingWaker::new();
        let waker = Waker::from(waker_state.clone());
        let mut cx = Context::from_waker(&waker);

        let (poll, old) = table.poll(slot, &mut cx);
        assert!(poll.is_pending());
        assert!(old.is_none());
        assert_eq!(waker_state.count(), 0);

        match table.settle(slot, Ok(42)) {
            SettleOutcome::Wake(Some(w)) => w.wake(),
            _ => panic!("expected Wake(Some(_))"),
        }
        assert_eq!(waker_state.count(), 1);

        let (poll, old) = table.poll(slot, &mut cx);
        assert_eq!(poll, Poll::Ready(Ok(42)));
        assert!(old.is_none());
        assert_eq!(table.free_head, Some(0));

        // Err path reuses slot 0
        let slot2 = table.allocate();
        assert_eq!(slot2, 0);
        assert_eq!(table.slots.len(), 1);

        let (poll, _) = table.poll(slot2, &mut cx);
        assert!(poll.is_pending());

        match table.settle(slot2, Err("boom")) {
            SettleOutcome::Wake(Some(w)) => w.wake(),
            _ => panic!("expected Wake(Some(_))"),
        }
        assert_eq!(waker_state.count(), 2);

        let (poll, _) = table.poll(slot2, &mut cx);
        assert_eq!(poll, Poll::Ready(Err("boom")));
        assert_eq!(table.free_head, Some(0));
    }

    #[test]
    fn settle_before_poll() {
        let mut table = SlotTable::<i32, i32>::new();
        let slot = table.allocate();

        // Settle before any poll registers a waker.
        match table.settle(slot, Ok(99)) {
            SettleOutcome::Wake(None) => {}
            _ => panic!("expected Wake(None)"),
        }

        let waker_state = CountingWaker::new();
        let waker = Waker::from(waker_state.clone());
        let mut cx = Context::from_waker(&waker);

        let (poll, old) = table.poll(slot, &mut cx);
        assert_eq!(poll, Poll::Ready(Ok(99)));
        assert!(old.is_none());
        assert_eq!(waker_state.count(), 0);
        assert_eq!(table.free_head, Some(0));
    }

    #[test]
    fn drop_before_settle_cancellation_and_late_settle_reuse() {
        let drops = Rc::new(Cell::new(0));
        let mut table = SlotTable::<DropCounter, DropCounter>::new();

        let slot = table.allocate();
        assert_eq!(slot, 0);

        let waker_state = CountingWaker::new();
        let waker = Waker::from(waker_state.clone());
        let mut cx = Context::from_waker(&waker);

        let (poll, _) = table.poll(slot, &mut cx);
        assert!(poll.is_pending());

        // Drop future before promise settles: slot becomes Abandoned, NOT free.
        match table.drop_slot(slot) {
            DropOutcome::Abandoned(Some(_w)) => {}
            _ => panic!("expected Abandoned(Some(_))"),
        }
        assert_eq!(table.free_head, None);

        // Allocating a new future must NOT reuse slot 0 while it is Abandoned.
        let other = table.allocate();
        assert_eq!(other, 1);
        assert_eq!(table.slots.len(), 2);

        // Late settlement of the abandoned promise drops the result and frees slot 0.
        match table.settle(slot, Ok(DropCounter::new(1, drops.clone()))) {
            SettleOutcome::DropResult(res) => {
                assert_eq!(res.unwrap().id, 1);
            }
            _ => panic!("expected DropResult"),
        }
        assert_eq!(drops.get(), 1);
        assert_eq!(waker_state.count(), 0);
        assert_eq!(table.free_head, Some(0));

        // Next allocation reuses slot 0 without growing the Vec.
        let reused = table.allocate();
        assert_eq!(reused, 0);
        assert_eq!(table.slots.len(), 2);

        // Clean up remaining slots.
        let _ = table.settle(other, Ok(DropCounter::new(2, drops.clone())));
        let _ = table.drop_slot(other);
        let _ = table.settle(reused, Err(DropCounter::new(3, drops.clone())));
        let _ = table.drop_slot(reused);
        assert_eq!(drops.get(), 3);
    }

    #[test]
    fn drop_after_settle_immediately_frees_slot_and_drops_value() {
        let drops = Rc::new(Cell::new(0));
        let mut table = SlotTable::<DropCounter, DropCounter>::new();

        let slot = table.allocate();
        let _ = table.settle(slot, Ok(DropCounter::new(7, drops.clone())));
        assert_eq!(drops.get(), 0);
        assert_eq!(table.free_head, None);

        // Drop before polling: value is returned for dropping and slot is immediately reusable.
        match table.drop_slot(slot) {
            DropOutcome::Freed(Ok(val)) => {
                assert_eq!(val.id, 7);
            }
            _ => panic!("expected Freed(Ok(_))"),
        }
        assert_eq!(drops.get(), 1);
        assert_eq!(table.free_head, Some(0));

        // Slot is immediately reused without waiting for another settle.
        assert_eq!(table.allocate(), 0);
        assert_eq!(table.slots.len(), 1);
    }

    #[test]
    fn multiple_concurrent_slots_and_freelist_reuse() {
        let mut table = SlotTable::<u32, u32>::new();
        let waker = Waker::from(CountingWaker::new());
        let mut cx = Context::from_waker(&waker);

        let s0 = table.allocate();
        let s1 = table.allocate();
        let s2 = table.allocate();
        let s3 = table.allocate();
        assert_eq!([s0, s1, s2, s3], [0, 1, 2, 3]);
        assert_eq!(table.slots.len(), 4);

        // Settle and complete out of order: s2, then s0.
        let _ = table.settle(s2, Ok(20));
        assert_eq!(table.poll(s2, &mut cx).0, Poll::Ready(Ok(20)));
        let _ = table.settle(s0, Ok(10));
        assert_eq!(table.poll(s0, &mut cx).0, Poll::Ready(Ok(10)));

        // LIFO free-list returns 0, then 2 without growing `slots`.
        let r0 = table.allocate();
        let r1 = table.allocate();
        assert_eq!(r0, 0);
        assert_eq!(r1, 2);
        assert_eq!(table.slots.len(), 4);

        // Next allocation grows to index 4 because free-list is now empty.
        let s4 = table.allocate();
        assert_eq!(s4, 4);
        assert_eq!(table.slots.len(), 5);

        // Verify all active slots receive their own independent results.
        let _ = table.settle(s1, Ok(11));
        let _ = table.settle(s3, Err(33));
        let _ = table.settle(r0, Ok(100));
        let _ = table.settle(r1, Ok(200));
        let _ = table.settle(s4, Ok(400));

        assert_eq!(table.poll(s1, &mut cx).0, Poll::Ready(Ok(11)));
        assert_eq!(table.poll(s3, &mut cx).0, Poll::Ready(Err(33)));
        assert_eq!(table.poll(r0, &mut cx).0, Poll::Ready(Ok(100)));
        assert_eq!(table.poll(r1, &mut cx).0, Poll::Ready(Ok(200)));
        assert_eq!(table.poll(s4, &mut cx).0, Poll::Ready(Ok(400)));

        // All 5 slots are now back on the free-list; allocating 5 more never grows Vec.
        let mut reused = Vec::new();
        for _ in 0..5 {
            reused.push(table.allocate());
        }
        reused.sort();
        assert_eq!(reused, vec![0, 1, 2, 3, 4]);
        assert_eq!(table.slots.len(), 5);
    }

    #[test]
    fn waker_replacement_on_repoll() {
        let mut table = SlotTable::<i32, i32>::new();
        let slot = table.allocate();

        let w1_state = CountingWaker::new();
        let w1 = Waker::from(w1_state.clone());
        let mut cx1 = Context::from_waker(&w1);

        // First poll registers w1.
        let (poll, old) = table.poll(slot, &mut cx1);
        assert!(poll.is_pending());
        assert!(old.is_none());

        // Re-poll with equivalent waker keeps w1 without replacing.
        let (poll, old) = table.poll(slot, &mut cx1);
        assert!(poll.is_pending());
        assert!(old.is_none());

        // Re-poll with a different waker replaces w1 with w2.
        let w2_state = CountingWaker::new();
        let w2 = Waker::from(w2_state.clone());
        let mut cx2 = Context::from_waker(&w2);

        let (poll, old) = table.poll(slot, &mut cx2);
        assert!(poll.is_pending());
        assert!(old.is_some());

        // Settlement wakes ONLY w2, not w1.
        match table.settle(slot, Ok(7)) {
            SettleOutcome::Wake(Some(w)) => w.wake(),
            _ => panic!("expected Wake(Some(_))"),
        }
        assert_eq!(w1_state.count(), 0);
        assert_eq!(w2_state.count(), 1);

        assert_eq!(table.poll(slot, &mut cx2).0, Poll::Ready(Ok(7)));
    }

    #[test]
    fn repoll_after_completion_and_traits() {
        fn assert_unpin<T: Unpin>() {}
        fn assert_debug<T: fmt::Debug>() {}
        assert_unpin::<JsFuture>();
        assert_debug::<JsFuture>();

        let mut completed = JsFuture {
            slot: None,
            _marker: PhantomData,
        };
        assert_eq!(format!("{completed:?}"), "JsFuture { slot: None }");

        let waker = Waker::from(CountingWaker::new());
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut completed).poll(&mut cx).is_pending());
    }

    #[test]
    fn reentrant_waker_in_on_settle_does_not_borrow_conflict() {
        struct ReentrantWaker {
            polled: AtomicUsize,
            slot: u32,
        }

        impl Wake for ReentrantWaker {
            fn wake(self: Arc<Self>) {
                // Re-enter SLOTS inside `waker.wake()` to prove `on_settle`
                // released `SLOTS.borrow_mut()` before waking.
                let dummy = Waker::from(CountingWaker::new());
                let mut cx = Context::from_waker(&dummy);
                let (poll, _) = SLOTS.with(|slots| slots.borrow_mut().poll(self.slot, &mut cx));
                assert!(poll.is_ready());
                self.polled.fetch_add(1, Ordering::SeqCst);
            }
        }

        let slot = SLOTS.with(|slots| slots.borrow_mut().allocate());
        let reentrant = Arc::new(ReentrantWaker {
            polled: AtomicUsize::new(0),
            slot,
        });
        let waker = Waker::from(reentrant.clone());
        let mut cx = Context::from_waker(&waker);

        let (poll, _) = SLOTS.with(|slots| slots.borrow_mut().poll(slot, &mut cx));
        assert!(poll.is_pending());

        on_settle(slot, true, JsValue::UNDEFINED);
        assert_eq!(reentrant.polled.load(Ordering::SeqCst), 1);
    }
}
