use std::any::Any;
use std::sync::Arc;
use parking_lot::RwLock;

pub trait Event: Send + Sync + 'static {
    fn event_type(&self) -> &'static str;
    fn as_any(&self) -> &dyn Any;
}

pub type ListenerFn = Box<dyn Fn(&dyn Event) + Send + Sync>;

/// Listeners are kept behind `Arc` so dispatch can run against a snapshot
/// without holding the lock: subscribing from inside a listener would
/// otherwise deadlock (read guard held while requesting a write guard).
type SharedListener = Arc<dyn Fn(&dyn Event) + Send + Sync>;

pub struct EventBus {
    listeners: RwLock<Vec<SharedListener>>,
    event_queue: RwLock<Vec<Box<dyn Event>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            listeners: RwLock::new(Vec::new()),
            event_queue: RwLock::new(Vec::new()),
        }
    }

    pub fn subscribe<F>(&self, listener: F)
    where
        F: Fn(&dyn Event) + Send + Sync + 'static,
    {
        let listener: ListenerFn = Box::new(listener);
        self.listeners.write().push(Arc::from(listener));
    }

    pub fn emit<E: Event>(&self, event: E) {
        self.event_queue.write().push(Box::new(event));
    }

    /// Dispatches the events queued at the time of the call, in FIFO order,
    /// to each listener in subscription order. Events emitted by listeners
    /// stay queued for the next call; listeners subscribed during dispatch
    /// only observe later events.
    pub fn process_events(&self) {
        let events: Vec<Box<dyn Event>> = std::mem::take(&mut *self.event_queue.write());
        if events.is_empty() {
            return;
        }
        let listeners: Vec<SharedListener> = self.listeners.read().clone();

        for event in events {
            for listener in &listeners {
                listener(event.as_ref());
            }
        }
    }

    pub fn listener_count(&self) -> usize {
        self.listeners.read().len()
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
    use std::sync::atomic::{AtomicBool, Ordering};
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

    #[test]
    fn events_and_listeners_dispatch_in_fifo_order() {
        let bus = EventBus::new();
        let log: Log = Arc::new(Mutex::new(Vec::new()));

        for listener_id in [1, 2] {
            let log = Arc::clone(&log);
            bus.subscribe(move |event| {
                let value = event
                    .as_any()
                    .downcast_ref::<TestEvent>()
                    .unwrap()
                    .value;
                record(&log, listener_id, value);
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
            let value = event
                .as_any()
                .downcast_ref::<TestEvent>()
                .unwrap()
                .value;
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
            let value = event
                .as_any()
                .downcast_ref::<TestEvent>()
                .unwrap()
                .value;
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
            let value = event
                .as_any()
                .downcast_ref::<TestEvent>()
                .unwrap()
                .value;
            record(&log_for_listener, 2, value);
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
    fn event_type_is_reported_and_payload_downcasts() {
        let bus = EventBus::new();
        let seen: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_for_listener = Arc::clone(&seen);
        bus.subscribe(move |event| {
            seen_for_listener.lock().unwrap().push(event.event_type());
            assert_eq!(
                event.as_any().downcast_ref::<TestEvent>().unwrap().value,
                7
            );
        });
        bus.emit(TestEvent { value: 7 });
        bus.process_events();
        assert_eq!(*seen.lock().unwrap(), vec!["TestEvent"]);
    }

    #[test]
    fn counting_helpers_reflect_state() {
        let bus = EventBus::default();
        assert_eq!(bus.listener_count(), 0);
        assert_eq!(bus.pending_events(), 0);
        bus.subscribe(|_| {});
        bus.emit(TestEvent { value: 0 });
        assert_eq!(bus.listener_count(), 1);
        assert_eq!(bus.pending_events(), 1);
        bus.process_events();
        assert_eq!(bus.pending_events(), 0);
    }
}
