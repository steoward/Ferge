use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use parking_lot::RwLock;

pub trait Event: Send + Sync + 'static {
    fn event_type(&self) -> &'static str;
    fn as_any(&self) -> &dyn Any;
}

pub type ListenerFn = Box<dyn Fn(&dyn Event) + Send + Sync>;

/// Identifies a listener registered with [`EventBus::subscribe`].
///
/// Subscription ids are identifiers, not capabilities: they are sequential
/// and guessable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

/// Listeners are kept behind `Arc` so dispatch can run against a snapshot
/// without holding the lock: subscribing from inside a listener would
/// otherwise deadlock (read guard held while requesting a write guard).
type SharedListener = Arc<dyn Fn(&dyn Event) + Send + Sync>;

pub struct EventBus {
    listeners: RwLock<Vec<(SubscriptionId, SharedListener)>>,
    event_queue: RwLock<Vec<Box<dyn Event>>>,
    next_subscription: AtomicU64,
    listener_panics: AtomicUsize,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            listeners: RwLock::new(Vec::new()),
            event_queue: RwLock::new(Vec::new()),
            next_subscription: AtomicU64::new(0),
            listener_panics: AtomicUsize::new(0),
        }
    }

    /// Adds a listener and returns the id needed to [`Self::unsubscribe`] it.
    ///
    /// Panics if the `u64` subscription id space is exhausted: wrapping would
    /// hand out an id that is already live and make `unsubscribe` remove the
    /// wrong listener.
    pub fn subscribe<F>(&self, listener: F) -> SubscriptionId
    where
        F: Fn(&dyn Event) + Send + Sync + 'static,
    {
        let id = SubscriptionId(
            self.next_subscription
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("EventBus: subscription id space exhausted"),
        );
        let listener: ListenerFn = Box::new(listener);
        self.listeners.write().push((id, Arc::from(listener)));
        id
    }

    /// Removes a listener. Returns `false` if the id is unknown or already
    /// removed. Because dispatch runs on a snapshot, a listener unsubscribed
    /// during dispatch still sees the remaining events of that batch.
    pub fn unsubscribe(&self, id: SubscriptionId) -> bool {
        let mut listeners = self.listeners.write();
        let before = listeners.len();
        listeners.retain(|(listener_id, _)| *listener_id != id);
        listeners.len() != before
    }

    pub fn emit<E: Event>(&self, event: E) {
        self.event_queue.write().push(Box::new(event));
    }

    /// Dispatches the events queued at the time of the call, in FIFO order,
    /// to each listener in subscription order.
    ///
    /// Ordering is batch-local: events emitted by listeners stay queued for
    /// the next call, listeners subscribed during dispatch only observe later
    /// events, and a listener that calls `process_events` re-entrantly starts
    /// a nested batch (so nested events can be delivered before the outer
    /// batch finishes). No events are lost or duplicated.
    ///
    /// A panicking listener is isolated: the panic is caught, counted (see
    /// [`Self::listener_panic_count`]), and the remaining listeners and
    /// events are still dispatched.
    pub fn process_events(&self) {
        let events: Vec<Box<dyn Event>> = std::mem::take(&mut *self.event_queue.write());
        if events.is_empty() {
            return;
        }
        let listeners: Vec<SharedListener> = self
            .listeners
            .read()
            .iter()
            .map(|(_, listener)| Arc::clone(listener))
            .collect();

        for event in events {
            for listener in &listeners {
                let result = catch_unwind(AssertUnwindSafe(|| listener(event.as_ref())));
                if result.is_err() {
                    self.listener_panics.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn listener_count(&self) -> usize {
        self.listeners.read().len()
    }

    /// Number of listener panics caught during [`Self::process_events`].
    pub fn listener_panic_count(&self) -> usize {
        self.listener_panics.load(Ordering::Relaxed)
    }

    pub fn pending_events(&self) -> usize {
        self.event_queue.read().len()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

pub trait EventListener {
    fn on_event(&self, event: &dyn Event);
}

#[macro_export]
macro_rules! define_event {
    ($name:ident { $($field:ident : $type:ty),* $(,)? }) => {
        #[derive(Debug, Clone)]
        pub struct $name {
            $(pub $field: $type),*
        }

        impl $crate::event::Event for $name {
            fn event_type(&self) -> &'static str {
                stringify!($name)
            }

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Debug)]
    struct TestEvent {
        value: i32,
    }

    impl Event for TestEvent {
        fn event_type(&self) -> &'static str {
            "TestEvent"
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    type Log = Arc<Mutex<Vec<(i32, i32)>>>;

    fn record(log: &Log, listener: i32, value: i32) {
        log.lock().unwrap().push((listener, value));
    }

    fn log_entries(log: &Log) -> Vec<(i32, i32)> {
        log.lock().unwrap().clone()
    }

    fn event_value(event: &dyn Event) -> i32 {
        event.as_any().downcast_ref::<TestEvent>().unwrap().value
    }

    #[test]
    fn events_and_listeners_dispatch_in_fifo_order() {
        let bus = EventBus::new();
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        for listener_id in [1, 2] {
            let log = Arc::clone(&log);
            bus.subscribe(move |event| {
                record(&log, listener_id, event_value(event));
            });
        }

        bus.emit(TestEvent { value: 1 });
        bus.emit(TestEvent { value: 2 });
        assert_eq!(bus.pending_events(), 2);
        bus.process_events();

        assert_eq!(
            log_entries(&log),
            vec![(1, 1), (2, 1), (1, 2), (2, 2)]
        );
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn events_emitted_during_dispatch_are_queued_for_later() {
        let bus = Arc::new(EventBus::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let bus_for_listener = Arc::clone(&bus);
        let log_for_listener = Arc::clone(&log);
        bus.subscribe(move |event| {
            let value = event_value(event);
            record(&log_for_listener, 1, value);
            if value == 1 {
                bus_for_listener.emit(TestEvent { value: 2 });
            }
        });

        bus.emit(TestEvent { value: 1 });
        bus.process_events();
        assert_eq!(log_entries(&log), vec![(1, 1)]);
        assert_eq!(bus.pending_events(), 1);

        bus.process_events();
        assert_eq!(log_entries(&log), vec![(1, 1), (1, 2)]);
    }

    #[test]
    fn reentrant_dispatch_is_deterministic() {
        let bus = Arc::new(EventBus::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let bus_for_listener = Arc::clone(&bus);
        let log_for_listener = Arc::clone(&log);
        bus.subscribe(move |event| {
            let value = event_value(event);
            record(&log_for_listener, 1, value);
            if value == 1 {
                bus_for_listener.emit(TestEvent { value: 3 });
                // Nested dispatch drains the event emitted above before the
                // outer loop continues with the next queued event.
                bus_for_listener.process_events();
            }
        });
        let log_for_listener = Arc::clone(&log);
        bus.subscribe(move |event| {
            record(&log_for_listener, 2, event_value(event));
        });

        bus.emit(TestEvent { value: 1 });
        bus.emit(TestEvent { value: 2 });
        bus.process_events();

        assert_eq!(
            log_entries(&log),
            vec![(1, 1), (1, 3), (2, 3), (2, 1), (1, 2), (2, 2)]
        );
    }

    #[test]
    fn subscribing_during_dispatch_takes_effect_on_the_next_dispatch() {
        let bus = Arc::new(EventBus::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let subscribed = Arc::new(AtomicBool::new(false));

        let bus_for_listener = Arc::clone(&bus);
        let log_for_listener = Arc::clone(&log);
        let subscribed_for_listener = Arc::clone(&subscribed);
        bus.subscribe(move |_| {
            record(&log_for_listener, 1, 0);
            if !subscribed_for_listener.swap(true, Ordering::SeqCst) {
                let bus = Arc::clone(&bus_for_listener);
                let log = Arc::clone(&log_for_listener);
                bus.subscribe(move |_| record(&log, 2, 0));
            }
        });

        bus.emit(TestEvent { value: 0 });
        bus.process_events();
        // The new listener did not see the event already being dispatched.
        assert_eq!(log_entries(&log), vec![(1, 0)]);
        assert_eq!(bus.listener_count(), 2);

        bus.emit(TestEvent { value: 0 });
        bus.process_events();
        assert_eq!(log_entries(&log), vec![(1, 0), (1, 0), (2, 0)]);
    }

    #[test]
    fn a_panicking_listener_does_not_drop_the_batch() {
        let bus = EventBus::new();
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let first_log = Arc::clone(&log);
        bus.subscribe(move |event| record(&first_log, 1, event_value(event)));
        bus.subscribe(|_| panic!("listener boom"));
        let third_log = Arc::clone(&log);
        bus.subscribe(move |event| record(&third_log, 3, event_value(event)));

        bus.emit(TestEvent { value: 1 });
        bus.emit(TestEvent { value: 2 });
        // Must not unwind: the panicking listener is isolated.
        bus.process_events();

        assert_eq!(
            log_entries(&log),
            vec![(1, 1), (3, 1), (1, 2), (3, 2)]
        );
        assert_eq!(bus.listener_panic_count(), 2);
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn a_panicking_listener_keeps_events_it_emitted_before_panicking() {
        let bus = Arc::new(EventBus::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let bus_for_listener = Arc::clone(&bus);
        bus.subscribe(move |event| {
            if event_value(event) == 1 {
                bus_for_listener.emit(TestEvent { value: 2 });
                panic!("boom after emit");
            }
        });
        let log_for_listener = Arc::clone(&log);
        bus.subscribe(move |event| record(&log_for_listener, 2, event_value(event)));

        bus.emit(TestEvent { value: 1 });
        bus.process_events();
        // The panic is isolated and the event it emitted is still queued.
        assert_eq!(bus.listener_panic_count(), 1);
        assert_eq!(bus.pending_events(), 1);
        assert_eq!(log_entries(&log), vec![(2, 1)]);

        bus.process_events();
        assert_eq!(log_entries(&log), vec![(2, 1), (2, 2)]);
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn nested_dispatch_isolates_a_panicking_listener_without_losing_events() {
        let bus = Arc::new(EventBus::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let bus_for_listener = Arc::clone(&bus);
        let log_for_listener = Arc::clone(&log);
        bus.subscribe(move |event| {
            let value = event_value(event);
            record(&log_for_listener, 1, value);
            if value == 1 {
                bus_for_listener.emit(TestEvent { value: 3 });
                // Nested batch: the panic below happens inside it, not in the
                // outer dispatch.
                bus_for_listener.process_events();
            }
        });
        bus.subscribe(|event| {
            if event_value(event) == 3 {
                panic!("nested listener boom");
            }
        });
        let log_for_listener = Arc::clone(&log);
        bus.subscribe(move |event| record(&log_for_listener, 3, event_value(event)));

        bus.emit(TestEvent { value: 1 });
        bus.emit(TestEvent { value: 2 });
        bus.process_events();

        // Every non-panicking listener saw every event exactly once, in both
        // the nested and the outer batch.
        assert_eq!(
            log_entries(&log),
            vec![(1, 1), (1, 3), (3, 3), (3, 1), (1, 2), (3, 2)]
        );
        assert_eq!(bus.listener_panic_count(), 1);
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn concurrent_subscribe_unsubscribe_and_dispatch_are_safe() {
        let bus = Arc::new(EventBus::new());
        let hits = Arc::new(AtomicUsize::new(0));
        let mut ids = Vec::new();
        for _ in 0..8 {
            let hits = Arc::clone(&hits);
            ids.push(bus.subscribe(move |_| {
                hits.fetch_add(1, Ordering::Relaxed);
            }));
        }

        std::thread::scope(|scope| {
            let bus_for_dispatch = Arc::clone(&bus);
            scope.spawn(move || {
                for _ in 0..300 {
                    bus_for_dispatch.emit(TestEvent { value: 0 });
                    bus_for_dispatch.process_events();
                }
            });
            let bus_for_subscribe = Arc::clone(&bus);
            scope.spawn(move || {
                for _ in 0..300 {
                    let id = bus_for_subscribe.subscribe(|_| {});
                    assert!(bus_for_subscribe.unsubscribe(id));
                }
            });
            for id in ids {
                let bus_for_unsubscribe = Arc::clone(&bus);
                scope.spawn(move || {
                    assert!(bus_for_unsubscribe.unsubscribe(id));
                });
            }
        });

        // Snapshot dispatch keeps unsubscribed listeners alive until their
        // batch finishes, but nothing is left registered afterwards.
        assert_eq!(bus.listener_count(), 0);
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn concurrent_dispatch_delivers_every_event_exactly_once_per_listener() {
        let bus = Arc::new(EventBus::new());
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_listener = Arc::clone(&hits);
        bus.subscribe(move |_| {
            hits_for_listener.fetch_add(1, Ordering::Relaxed);
        });

        const EVENTS: usize = 2_000;
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let bus = Arc::clone(&bus);
                scope.spawn(move || {
                    for _ in 0..EVENTS {
                        bus.process_events();
                    }
                });
            }
            for value in 0..EVENTS {
                bus.emit(TestEvent {
                    value: value as i32,
                });
            }
        });

        // Empty the queue of anything the workers did not reach; every event
        // was queued once and must reach the single listener exactly once,
        // whichever dispatcher took its batch.
        bus.process_events();
        assert_eq!(hits.load(Ordering::Relaxed), EVENTS);
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn adversarial_subscription_churn_during_concurrent_dispatch() {
        use std::collections::HashSet;
        use std::sync::atomic::AtomicI64;
        use std::sync::{mpsc, Barrier};
        use std::time::Duration;

        const DISPATCHERS: usize = 4;
        const CHURNERS: usize = 2;
        const ROUNDS: usize = 10;
        const EVENTS_PER_ROUND: usize = 50;
        const TOTAL_EVENTS: usize = ROUNDS * EVENTS_PER_ROUND;
        const DISPATCH_CALLS_PER_ROUND: usize = 8;
        const MAX_CHURN_OPS: usize = 2_000;

        // Run the stress body on a detached thread so that a deadlock fails the
        // test through the watchdog instead of hanging the whole suite.
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let body = std::thread::spawn(move || {
            let bus = Arc::new(EventBus::new());
            let model_listeners = Arc::new(AtomicI64::new(0));
            let mut base_ids = Vec::new();

            // Listeners that stay subscribed for the whole run: each event must
            // reach every one of them exactly once.
            let mut stable_logs = Vec::new();
            for _ in 0..4 {
                let log: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
                stable_logs.push(Arc::clone(&log));
                base_ids.push(bus.subscribe(move |event| {
                    log.lock().unwrap().push(event_value(event) as usize);
                }));
                model_listeners.fetch_add(1, Ordering::Relaxed);
            }

            // Panics on a deterministic tenth of the events.
            let panic_hits = Arc::new(AtomicUsize::new(0));
            let panic_hits_for = Arc::clone(&panic_hits);
            base_ids.push(bus.subscribe(move |event| {
                let value = event_value(event) as usize;
                panic_hits_for.fetch_add(1, Ordering::Relaxed);
                if value.is_multiple_of(10) {
                    panic!("stress: listener boom on event {value}");
                }
            }));
            model_listeners.fetch_add(1, Ordering::Relaxed);

            // Deliberately slow, without sleeping.
            let slow_hits = Arc::new(AtomicUsize::new(0));
            let slow_hits_for = Arc::clone(&slow_hits);
            base_ids.push(bus.subscribe(move |_| {
                slow_hits_for.fetch_add(1, Ordering::Relaxed);
                let mut sink = 0u64;
                for _ in 0..2_000 {
                    sink = sink.wrapping_add(std::hint::black_box(1));
                }
                std::hint::black_box(sink);
            }));
            model_listeners.fetch_add(1, Ordering::Relaxed);

            // Victim removed by the next listener from inside its callback.
            let victim_hits = Arc::new(AtomicUsize::new(0));
            let victim_hits_for = Arc::clone(&victim_hits);
            let victim_id = bus.subscribe(move |_| {
                victim_hits_for.fetch_add(1, Ordering::Relaxed);
            });
            base_ids.push(victim_id);
            model_listeners.fetch_add(1, Ordering::Relaxed);

            let self_id_slot: Arc<Mutex<Option<SubscriptionId>>> = Arc::new(Mutex::new(None));
            let unsubscribe_results: Arc<Mutex<Vec<(bool, bool)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let unsubscriber_hits = Arc::new(AtomicUsize::new(0));
            let unsubscribed_once = Arc::new(AtomicBool::new(false));
            let unsubscriber_id = bus.subscribe({
                let bus = Arc::clone(&bus);
                let slot = Arc::clone(&self_id_slot);
                let results = Arc::clone(&unsubscribe_results);
                let hits = Arc::clone(&unsubscriber_hits);
                let once = Arc::clone(&unsubscribed_once);
                let model = Arc::clone(&model_listeners);
                move |_| {
                    hits.fetch_add(1, Ordering::Relaxed);
                    if !once.swap(true, Ordering::SeqCst) {
                        let self_id = slot
                            .lock()
                            .unwrap()
                            .expect("self id installed before dispatch");
                        let self_removed = bus.unsubscribe(self_id);
                        let victim_removed = bus.unsubscribe(victim_id);
                        if self_removed {
                            model.fetch_sub(1, Ordering::Relaxed);
                        }
                        if victim_removed {
                            model.fetch_sub(1, Ordering::Relaxed);
                        }
                        results.lock().unwrap().push((self_removed, victim_removed));
                    }
                }
            });
            base_ids.push(unsubscriber_id);
            model_listeners.fetch_add(1, Ordering::Relaxed);
            *self_id_slot.lock().unwrap() = Some(unsubscriber_id);

            let ids_seen: Arc<Mutex<HashSet<u64>>> = Arc::new(Mutex::new(HashSet::new()));
            for id in &base_ids {
                assert!(ids_seen.lock().unwrap().insert(id.0));
            }

            let stop_churn = Arc::new(AtomicBool::new(false));
            let dispatch_start = Arc::new(Barrier::new(DISPATCHERS + 1));
            let dispatch_end = Arc::new(Barrier::new(DISPATCHERS + 1));
            let mut post_unsubscribe_deliveries = Vec::new();
            let mut post_unsubscribe_rounds = Vec::new();
            let mut baseline: Option<(usize, usize)> = None;

            std::thread::scope(|scope| {
                let mut dispatchers = Vec::new();
                for _ in 0..DISPATCHERS {
                    let bus = Arc::clone(&bus);
                    let start = Arc::clone(&dispatch_start);
                    let end = Arc::clone(&dispatch_end);
                    dispatchers.push(scope.spawn(move || {
                        for _ in 0..ROUNDS {
                            start.wait();
                            for _ in 0..DISPATCH_CALLS_PER_ROUND {
                                bus.process_events();
                            }
                            end.wait();
                        }
                    }));
                }

                let mut churners = Vec::new();
                for _ in 0..CHURNERS {
                    let bus = Arc::clone(&bus);
                    let ids_seen = Arc::clone(&ids_seen);
                    let model = Arc::clone(&model_listeners);
                    let stop = Arc::clone(&stop_churn);
                    churners.push(scope.spawn(move || {
                        for _ in 0..MAX_CHURN_OPS {
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            let id = bus.subscribe(|_| {});
                            assert!(
                                ids_seen.lock().unwrap().insert(id.0),
                                "subscription id reused"
                            );
                            model.fetch_add(1, Ordering::Relaxed);
                            assert!(bus.unsubscribe(id));
                            model.fetch_sub(1, Ordering::Relaxed);
                        }
                    }));
                }

                for round in 0..ROUNDS {
                    for i in 0..EVENTS_PER_ROUND {
                        bus.emit(TestEvent {
                            value: (round * EVENTS_PER_ROUND + i) as i32,
                        });
                    }
                    dispatch_start.wait();
                    dispatch_end.wait();

                    // Every dispatch call of this round has finished. No later
                    // dispatch (of this round's drain or of a next round) may
                    // reach a listener that was unsubscribed earlier.
                    let u_before = unsubscriber_hits.load(Ordering::Relaxed);
                    let v_before = victim_hits.load(Ordering::Relaxed);
                    let already_unsubscribed = unsubscribed_once.load(Ordering::SeqCst);
                    if already_unsubscribed {
                        match baseline {
                            Some(base) => {
                                post_unsubscribe_rounds.push((round, (u_before, v_before), base));
                            }
                            None => baseline = Some((u_before, v_before)),
                        }
                    }
                    bus.process_events();
                    if already_unsubscribed {
                        post_unsubscribe_deliveries.push((
                            round,
                            unsubscriber_hits.load(Ordering::Relaxed) - u_before,
                            victim_hits.load(Ordering::Relaxed) - v_before,
                        ));
                    }
                }

                stop_churn.store(true, Ordering::Relaxed);
                for churner in churners {
                    churner.join().unwrap();
                }
                for dispatcher in dispatchers {
                    dispatcher.join().unwrap();
                }
            });

            {
                let ids = ids_seen.lock().unwrap();
                let max = *ids.iter().max().unwrap();
                assert_eq!(
                    ids.len() as u64,
                    max + 1,
                    "subscription ids were reused or skipped"
                );
            }

            // The panicking listener saw every event and its panics were
            // caught without stopping the other listeners.
            assert_eq!(panic_hits.load(Ordering::Relaxed), TOTAL_EVENTS);
            assert_eq!(slow_hits.load(Ordering::Relaxed), TOTAL_EVENTS);
            assert_eq!(bus.listener_panic_count(), TOTAL_EVENTS / 10);

            // Exactly once per stable listener: no event lost or duplicated
            // across the dispatcher threads.
            let expected: Vec<usize> = (0..TOTAL_EVENTS).collect();
            for log in &stable_logs {
                let mut seen = log.lock().unwrap().clone();
                seen.sort_unstable();
                assert_eq!(seen, expected, "stable listener lost or duplicated");
            }

            assert!(unsubscribed_once.load(Ordering::SeqCst));
            assert!(unsubscriber_hits.load(Ordering::Relaxed) >= 1);
            assert!(victim_hits.load(Ordering::Relaxed) >= 1);
            assert_eq!(*unsubscribe_results.lock().unwrap(), vec![(true, true)]);
            for (round, seen, base) in post_unsubscribe_rounds {
                assert_eq!(
                    seen, base,
                    "unsubscribed listener ran in a dispatch of round {round}"
                );
            }
            for (round, u_extra, v_extra) in post_unsubscribe_deliveries {
                assert_eq!(u_extra, 0, "unsubscribed listener ran in round {round} drain");
                assert_eq!(v_extra, 0, "victim listener ran in round {round} drain");
            }

            // Final registration count matches the model: 8 base listeners,
            // minus the 2 removed during dispatch, churn balanced.
            assert_eq!(
                bus.listener_count() as i64,
                model_listeners.load(Ordering::Relaxed)
            );
            assert_eq!(bus.listener_count(), 6);
            assert_eq!(bus.pending_events(), 0);

            for id in base_ids {
                bus.unsubscribe(id);
            }
            assert_eq!(bus.listener_count(), 0);

            done_tx.send(()).unwrap();
        });

        match done_rx.recv_timeout(Duration::from_secs(30)) {
            Ok(()) => body.join().unwrap(),
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("event bus stress deadlocked"),
            Err(mpsc::RecvTimeoutError::Disconnected) => body.join().expect("stress body panicked"),
        }
    }

    #[test]
    fn unsubscribe_stops_a_listener() {
        let bus = EventBus::new();
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        let kept_log = Arc::clone(&log);
        let kept = bus.subscribe(move |event| record(&kept_log, 1, event_value(event)));
        let dropped_log = Arc::clone(&log);
        let dropped = bus.subscribe(move |event| record(&dropped_log, 2, event_value(event)));
        assert_ne!(kept, dropped);

        bus.emit(TestEvent { value: 0 });
        bus.process_events();
        assert_eq!(log_entries(&log), vec![(1, 0), (2, 0)]);

        assert!(bus.unsubscribe(dropped));
        assert!(!bus.unsubscribe(dropped));
        assert_eq!(bus.listener_count(), 1);

        bus.emit(TestEvent { value: 0 });
        bus.process_events();
        assert_eq!(log_entries(&log), vec![(1, 0), (2, 0), (1, 0)]);
    }

    #[test]
    fn unsubscribe_during_dispatch_takes_effect_next_dispatch() {
        let bus = Arc::new(EventBus::new());
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let own_id: Arc<Mutex<Option<SubscriptionId>>> = Arc::new(Mutex::new(None));

        let bus_for_listener = Arc::clone(&bus);
        let log_for_listener = Arc::clone(&log);
        let id_for_listener = Arc::clone(&own_id);
        let id = bus.subscribe(move |event| {
            let value = event_value(event);
            record(&log_for_listener, 1, value);
            if let Some(id) = id_for_listener.lock().unwrap().take() {
                assert!(bus_for_listener.unsubscribe(id));
            }
        });
        *own_id.lock().unwrap() = Some(id);

        bus.emit(TestEvent { value: 1 });
        bus.emit(TestEvent { value: 2 });
        bus.process_events();
        // Snapshot semantics: the listener still saw the rest of the batch.
        assert_eq!(log_entries(&log), vec![(1, 1), (1, 2)]);

        bus.emit(TestEvent { value: 3 });
        bus.process_events();
        assert_eq!(log_entries(&log), vec![(1, 1), (1, 2)]);
        assert_eq!(bus.listener_count(), 0);
    }

    #[test]
    fn event_type_is_reported_and_payload_downcasts() {
        let bus = EventBus::new();
        let seen: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_for_listener = Arc::clone(&seen);
        bus.subscribe(move |event| {
            seen_for_listener.lock().unwrap().push(event.event_type());
            assert_eq!(event_value(event), 7);
        });
        bus.emit(TestEvent { value: 7 });
        bus.process_events();
        assert_eq!(*seen.lock().unwrap(), vec!["TestEvent"]);
    }

    #[test]
    fn subscription_id_exhaustion_panics_instead_of_reusing_ids() {
        let bus = EventBus::new();
        bus.next_subscription
            .store(u64::MAX - 1, Ordering::Relaxed);

        let last = bus.subscribe(|_| {});
        assert_eq!(last.0, u64::MAX - 1);
        assert_eq!(bus.next_subscription.load(Ordering::Relaxed), u64::MAX);

        // No wrap: the next subscribe fails instead of reusing id 0.
        let result = catch_unwind(AssertUnwindSafe(|| bus.subscribe(|_| {})));
        assert!(result.is_err());
        assert_eq!(bus.listener_count(), 1);
        assert_eq!(bus.next_subscription.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn counting_helpers_reflect_state() {
        let bus = EventBus::default();
        assert_eq!(bus.listener_count(), 0);
        assert_eq!(bus.pending_events(), 0);
        assert_eq!(bus.listener_panic_count(), 0);
        bus.subscribe(|_| {});
        bus.emit(TestEvent { value: 0 });
        assert_eq!(bus.listener_count(), 1);
        assert_eq!(bus.pending_events(), 1);
        bus.process_events();
        assert_eq!(bus.pending_events(), 0);
    }
}
