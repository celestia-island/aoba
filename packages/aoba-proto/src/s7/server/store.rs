use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
};

/// Area codes recognised by the simulated PLC.
pub mod area {
    pub const PROCESS_INPUTS: u8 = 0x81;
    pub const PROCESS_OUTPUTS: u8 = 0x82;
    pub const MARKERS: u8 = 0x83;
    pub const DATA_BLOCK: u8 = 0x84;
    pub const INSTANCE_DB: u8 = 0x85;
    pub const LOCAL_DATA: u8 = 0x86;
    pub const TIMER: u8 = 0x1D;
    pub const COUNTER: u8 = 0x1C;
}

/// CPU run-state for the simulated PLC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuState {
    Run,
    #[default]
    Stop,
}

/// Callback invoked with a data-access event.
pub type EventCallback = Arc<dyn Fn(&EventInfo) + Send + Sync>;
/// Callback invoked with a log line.
pub type LogCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Information about a data-access event passed to callbacks.
#[derive(Debug, Clone)]
pub struct EventInfo {
    pub event: &'static str, // "read" | "write" | "cpu_stop" | "cpu_start"
    pub area: u8,
    pub db_number: u16,
    pub start: u32,
    pub length: u32,
}

/// Maximum read count per single [`DataStore::read_area`] / [`DataStore::read_bytes`]
/// call so an untrusted u32 length from a peer cannot OOM the simulator.
const MAX_READ_BYTES: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// DataStore – multi-area, CPU state, callbacks
// ---------------------------------------------------------------------------

/// A unified data store that maps `(area, db_number, offset) -> u8`.
///
/// Supports:
/// - Arbitrary area codes (PI / PA / MK / DB / TI / CT / …)
/// - Per-area registration (`register_area` / `unregister_area`)
/// - CPU run-state (`cpu_state` / `set_cpu_state`)
/// - Re-entrant-safe read / write / CPU-state event callbacks
#[derive(Clone)]
pub struct DataStore {
    inner: Arc<Mutex<StoreInner>>,
}

impl Default for DataStore {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreInner {
                data: HashMap::new(),
                cpu_state: CpuState::Stop,
                clock: [0u8; 8],
                registered_areas: HashMap::new(),
                locked_areas: HashMap::new(),
                events: VecDeque::new(),
                event_mask: 0xFFFF_FFFF,
                client_count: 0,
                read_callbacks: Vec::new(),
                write_callbacks: Vec::new(),
                event_callbacks: Vec::new(),
            })),
        }
    }
}

/// Server and CPU status returned by [`DataStore::get_status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerStatus {
    /// 0 = stopped, 1 = running
    pub server_running: bool,
    pub cpu_state: CpuState,
    pub clients_count: usize,
}

struct StoreInner {
    /// `(area_code, db_number, offset) -> byte`
    data: HashMap<(u8, u16, u32), u8>,
    cpu_state: CpuState,
    /// Simulated RTC: 8 BCD bytes in S7 DATE_AND_TIME order.
    clock: [u8; 8],
    /// Set of registered area codes (area_code -> size hint).
    registered_areas: HashMap<u8, usize>,
    /// Locked areas — writes to locked areas are rejected.
    locked_areas: HashMap<u8, bool>,
    /// Event log queue (capped at 1024).
    events: VecDeque<EventInfo>,
    /// Bitmask filter: only events whose kind matches are enqueued.
    event_mask: u32,
    /// Connected client count (incremented/decremented by dispatch).
    pub(crate) client_count: usize,
    read_callbacks: Vec<EventCallback>,
    write_callbacks: Vec<EventCallback>,
    event_callbacks: Vec<LogCallback>,
}

impl DataStore {
    /// Create a new empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire the inner mutex, recovering the inner state if a previous holder
    /// panicked instead of crashing every subsequent server operation.
    fn lock_inner(&self) -> std::sync::MutexGuard<'_, StoreInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // -- Area registration ---------------------------------------------------

    /// Register a memory area.  `size` is a hint; reads beyond written bytes
    /// return zeros.
    pub fn register_area(&self, area_code: u8, size: usize) {
        let mut inner = self.lock_inner();
        inner.registered_areas.insert(area_code, size);
    }

    /// Unregister a previously registered area.
    pub fn unregister_area(&self, area_code: u8) {
        let mut inner = self.lock_inner();
        inner.registered_areas.remove(&area_code);
        // Also purge stored bytes for this area.
        inner.data.retain(|k, _| k.0 != area_code);
    }

    /// Check whether an area is registered.
    pub fn is_area_registered(&self, area_code: u8) -> bool {
        self.lock_inner().registered_areas.contains_key(&area_code)
    }

    /// Return the set of registered area codes (sorted for determinism).
    pub fn registered_areas(&self) -> Vec<u8> {
        let mut areas: Vec<u8> = self.lock_inner().registered_areas.keys().copied().collect();
        areas.sort_unstable();
        areas
    }

    // -- Area lock / unlock --------------------------------------------------

    /// Lock an area: subsequent write_area calls to this area return without
    /// modifying data (silently skipped, matching C snap7 Srv_LockArea behaviour).
    pub fn lock_area(&self, area_code: u8) {
        self.lock_inner().locked_areas.insert(area_code, true);
    }

    /// Unlock an area previously locked with [`lock_area`](Self::lock_area).
    pub fn unlock_area(&self, area_code: u8) {
        self.lock_inner().locked_areas.remove(&area_code);
    }

    /// Return whether an area is currently locked.
    pub fn is_area_locked(&self, area_code: u8) -> bool {
        self.lock_inner().locked_areas.contains_key(&area_code)
    }

    // -- Server status -------------------------------------------------------

    /// Return current server/CPU status and connected client count.
    pub fn get_status(&self) -> ServerStatus {
        let inner = self.lock_inner();
        ServerStatus {
            server_running: true,
            cpu_state: inner.cpu_state,
            clients_count: inner.client_count,
        }
    }

    /// Increment the internal client counter (called by dispatch on connect).
    pub fn client_connected(&self) {
        self.lock_inner().client_count += 1;
    }

    /// Decrement the internal client counter (called by dispatch on disconnect).
    pub(crate) fn client_disconnected(&self) {
        let mut inner = self.lock_inner();
        inner.client_count = inner.client_count.saturating_sub(1);
    }

    // -- Event queue ---------------------------------------------------------

    /// Return the current event filter mask.
    pub fn get_mask(&self) -> u32 {
        self.lock_inner().event_mask
    }

    /// Set the event filter mask. Only events whose kind-bit is set are enqueued.
    pub fn set_mask(&self, mask: u32) {
        self.lock_inner().event_mask = mask;
    }

    /// Drain the event queue.
    pub fn clear_events(&self) {
        self.lock_inner().events.clear();
    }

    /// Pop the oldest event from the queue. Returns `None` when empty.
    pub fn pick_event(&self) -> Option<EventInfo> {
        self.lock_inner().events.pop_front()
    }

    /// Push an event into the queue (respects mask; queue capped at 1024).
    #[allow(dead_code)]
    pub(crate) fn enqueue_event(&self, info: EventInfo, kind_bit: u32) {
        let mut inner = self.lock_inner();
        if inner.event_mask & kind_bit == 0 {
            return;
        }
        if inner.events.len() >= 1024 {
            inner.events.pop_front(); // drop oldest when full
        }
        inner.events.push_back(info);
    }

    // -- CPU state -----------------------------------------------------------

    /// Current simulated CPU state.
    pub fn cpu_state(&self) -> CpuState {
        self.lock_inner().cpu_state
    }

    /// Set the simulated CPU state and fire `event_callbacks`.
    pub fn set_cpu_state(&self, state: CpuState) {
        {
            let mut inner = self.lock_inner();
            inner.cpu_state = state;
        } // release lock before calling callbacks

        let event = match state {
            CpuState::Run => "cpu_start",
            CpuState::Stop => "cpu_stop",
        };
        self.fire_event(event);
    }

    // -- Clock ---------------------------------------------------------------

    /// Return the simulated RTC as 8 BCD bytes (S7 DATE_AND_TIME format).
    pub fn get_clock(&self) -> [u8; 8] {
        self.lock_inner().clock
    }

    /// Set the simulated RTC from 8 BCD bytes (S7 DATE_AND_TIME format).
    pub fn set_clock(&self, bytes: [u8; 8]) {
        self.lock_inner().clock = bytes;
    }

    // -- Data access (compatible with dispatch) ------------------------------

    /// Read a contiguous range of bytes from the DB area.
    pub fn read_bytes(&self, db: u16, start: u32, count: u32) -> Vec<u8> {
        self.read_area_bounded(area::DATA_BLOCK, db, start, count, false)
    }

    /// Read from an arbitrary area, firing read callbacks after releasing the lock.
    pub fn read_area(&self, area: u8, db: u16, start: u32, count: u32) -> Vec<u8> {
        self.read_area_bounded(area, db, start, count, true)
    }

    fn read_area_bounded(
        &self,
        area: u8,
        db: u16,
        start: u32,
        count: u32,
        notify: bool,
    ) -> Vec<u8> {
        let capped = usize::try_from(count)
            .unwrap_or(MAX_READ_BYTES)
            .min(MAX_READ_BYTES);
        let data: Vec<u8> = {
            let inner = self.lock_inner();
            let mut out = Vec::with_capacity(capped);
            for offset in start..start.saturating_add(capped as u32) {
                out.push(*inner.data.get(&(area, db, offset)).unwrap_or(&0));
            }
            out
        };

        if notify {
            // Fire read callbacks after releasing the lock (re-entrant safe).
            self.fire_read(&EventInfo {
                event: "read",
                area,
                db_number: db,
                start,
                length: capped as u32,
            });
        }
        data
    }

    /// Write to an arbitrary area.
    ///
    /// Silently no-ops if the area is currently locked via [`lock_area`](Self::lock_area).
    pub fn write_area(&self, area: u8, db: u16, start: u32, data: &[u8]) {
        {
            let mut inner = self.lock_inner();
            if inner.locked_areas.contains_key(&area) {
                return;
            }
            for (i, &byte) in data.iter().enumerate() {
                if let Ok(off) = u32::try_from(i) {
                    if let Some(offset) = start.checked_add(off) {
                        inner.data.insert((area, db, offset), byte);
                    }
                }
            }
        }

        self.fire_write(&EventInfo {
            event: "write",
            area,
            db_number: db,
            start,
            length: u32::try_from(data.len()).unwrap_or(u32::MAX),
        });
    }

    /// Write to DB area (convenience, retained for backward compat).
    pub fn write_bytes(&self, db: u16, start: u32, data: &[u8]) {
        self.write_area(area::DATA_BLOCK, db, start, data);
    }

    // -- Callbacks -----------------------------------------------------------

    /// Register a callback fired on every data read.
    pub fn on_read<F>(&self, cb: F)
    where
        F: Fn(&EventInfo) + Send + Sync + 'static,
    {
        self.lock_inner().read_callbacks.push(Arc::new(cb));
    }

    /// Register a callback fired on every data write.
    pub fn on_write<F>(&self, cb: F)
    where
        F: Fn(&EventInfo) + Send + Sync + 'static,
    {
        self.lock_inner().write_callbacks.push(Arc::new(cb));
    }

    /// Register a callback fired on CPU state changes and other server events.
    pub fn on_event<F>(&self, cb: F)
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        self.lock_inner().event_callbacks.push(Arc::new(cb));
    }

    // -- Internal helpers ----------------------------------------------------

    /// Snapshot the `Arc` callback list under the lock and invoke each callback
    /// AFTER releasing the lock. Using `Arc` (instead of `std::mem::take` +
    /// restore) avoids both mutex re-entrancy deadlocks when a callback reads or
    /// writes the store AND concurrent callback loss/overwrites.
    fn fire_read(&self, info: &EventInfo) {
        let callbacks = self.lock_inner().read_callbacks.clone();
        for cb in callbacks {
            cb(info);
        }
    }

    fn fire_write(&self, info: &EventInfo) {
        let callbacks = self.lock_inner().write_callbacks.clone();
        for cb in callbacks {
            cb(info);
        }
    }

    fn fire_event(&self, event: &str) {
        let callbacks = self.lock_inner().event_callbacks.clone();
        for cb in callbacks {
            cb(event);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_unset_returns_zeros() {
        let store = DataStore::new();
        let data = store.read_bytes(1, 0, 4);
        assert_eq!(data, vec![0, 0, 0, 0]);
    }

    #[test]
    fn write_then_read_roundtrip() {
        let store = DataStore::new();
        store.write_bytes(1, 0, &[0xDE, 0xAD, 0xBE, 0xEF]);
        let data = store.read_bytes(1, 0, 4);
        assert_eq!(data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn write_to_different_dbs_isolated() {
        let store = DataStore::new();
        store.write_bytes(1, 0, &[0xAA]);
        store.write_bytes(2, 0, &[0xBB]);
        assert_eq!(store.read_bytes(1, 0, 1), vec![0xAA]);
        assert_eq!(store.read_bytes(2, 0, 1), vec![0xBB]);
    }

    #[test]
    fn read_area_uses_area_code() {
        let store = DataStore::new();
        store.write_area(area::MARKERS, 0, 10, &[0x99]);
        let pa = store.read_area(area::PROCESS_OUTPUTS, 0, 10, 1);
        assert_eq!(pa, vec![0x00]); // different area → no data
        let mk = store.read_area(area::MARKERS, 0, 10, 1);
        assert_eq!(mk, vec![0x99]);
    }

    #[test]
    fn register_area_roundtrip() {
        let store = DataStore::new();
        assert!(!store.is_area_registered(0x81));
        store.register_area(0x81, 1024);
        store.register_area(0x84, 64);
        assert!(store.is_area_registered(0x81));
        assert_eq!(store.registered_areas(), vec![0x81, 0x84]);
        store.unregister_area(0x81);
        assert!(!store.is_area_registered(0x81));
        assert_eq!(store.registered_areas(), vec![0x84]);
    }

    #[test]
    fn locked_area_ignores_writes_and_unlock_restores() {
        let store = DataStore::new();
        store.write_area(area::MARKERS, 0, 0, &[0x11]);
        store.lock_area(area::MARKERS);
        assert!(store.is_area_locked(area::MARKERS));
        store.write_area(area::MARKERS, 0, 0, &[0x99]);
        assert_eq!(store.read_area(area::MARKERS, 0, 0, 1), vec![0x11]);

        store.unlock_area(area::MARKERS);
        assert!(!store.is_area_locked(area::MARKERS));
        store.write_area(area::MARKERS, 0, 0, &[0x22]);
        assert_eq!(store.read_area(area::MARKERS, 0, 0, 1), vec![0x22]);
    }

    #[test]
    fn cpu_state_defaults_to_stop() {
        let store = DataStore::new();
        assert_eq!(store.cpu_state(), CpuState::Stop);
    }

    #[test]
    fn cpu_state_transitions() {
        let store = DataStore::new();
        store.set_cpu_state(CpuState::Run);
        assert_eq!(store.cpu_state(), CpuState::Run);
        store.set_cpu_state(CpuState::Stop);
        assert_eq!(store.cpu_state(), CpuState::Stop);
    }

    #[test]
    fn write_callback_invoked() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let store = DataStore::new();
        let fired = Arc::new(AtomicBool::new(false));
        let f = fired.clone();
        store.on_write(move |_| {
            f.store(true, Ordering::SeqCst);
        });
        store.write_bytes(1, 0, &[0x01]);
        assert!(fired.load(Ordering::SeqCst));
    }

    #[test]
    fn event_callback_invoked() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let store = DataStore::new();
        let fired = Arc::new(AtomicBool::new(false));
        let f = fired.clone();
        store.on_event(move |e| {
            if e == "cpu_start" {
                f.store(true, Ordering::SeqCst);
            }
        });
        store.set_cpu_state(CpuState::Run);
        assert!(fired.load(Ordering::SeqCst));
    }

    #[test]
    fn reentrant_callbacks_do_not_deadlock_and_concurrent_callbacks_are_not_lost() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let store = DataStore::new();
        let read_hits = Arc::new(AtomicUsize::new(0));
        let write_hits = Arc::new(AtomicUsize::new(0));

        // Re-entrant read callback: reads the store from inside on_read.
        let s_read = store.clone();
        let rh = read_hits.clone();
        store.on_read(move |info| {
            let echo = s_read.read_bytes(info.db_number, info.start, 1);
            assert_eq!(echo.len(), 1);
            rh.fetch_add(1, Ordering::SeqCst);
        });

        // Re-entrant write callback: reads + updates CPU state from inside on_write.
        let s_write = store.clone();
        let wh = write_hits.clone();
        store.on_write(move |info| {
            let _ = s_write.read_area(info.area, info.db_number, info.start, 1);
            s_write.set_cpu_state(CpuState::Run);
            wh.fetch_add(1, Ordering::SeqCst);
        });

        // Concurrent writers exercising Arc-cloned callback lists (previously
        // `std::mem::take` + restore dropped whichever thread restored second).
        let mut threads = Vec::new();
        for i in 0..4u8 {
            let s = store.clone();
            threads.push(std::thread::spawn(move || {
                for j in 0..20u32 {
                    s.write_bytes(1, u32::from(i) * 100 + j, &[i]);
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }

        // 80 concurrent writes × 1 write callback + 1 nested read callback each = 80 each.
        assert_eq!(write_hits.load(Ordering::SeqCst), 80);
        assert_eq!(read_hits.load(Ordering::SeqCst), 80);
    }

    #[test]
    fn event_queue_mask_cap_clock_client_count_and_read_cap() {
        let store = DataStore::new();
        store.client_connected();
        store.client_connected();
        assert_eq!(store.get_status().clients_count, 2);
        store.client_disconnected();
        store.client_disconnected();
        store.client_disconnected();
        assert_eq!(store.get_status().clients_count, 0);

        // Clock roundtrip.
        let dt = [0x26, 0x01, 0x02, 0x20, 0x00, 0x30, 0x00, 0x00];
        store.set_clock(dt);
        assert_eq!(store.get_clock(), dt);

        // Mask filtering & 1024-entry FIFO cap.
        store.set_mask(0b01);
        assert_eq!(store.get_mask(), 0b01);
        store.enqueue_event(
            EventInfo {
                event: "read",
                area: area::DATA_BLOCK,
                db_number: 1,
                start: 99,
                length: 1,
            },
            0b10,
        );
        assert!(
            store.pick_event().is_none(),
            "masked-out bit must be dropped"
        );

        for i in 0..1030u32 {
            store.enqueue_event(
                EventInfo {
                    event: "read",
                    area: area::DATA_BLOCK,
                    db_number: 1,
                    start: i,
                    length: 1,
                },
                0b01,
            );
        }
        let first = store.pick_event().expect("oldest surviving event");
        assert_eq!(
            first.start, 6,
            "first 6 of 1030 entries evicted at cap 1024"
        );
        store.clear_events();
        assert!(store.pick_event().is_none());

        // Huge u32 read count is bounded to MAX_READ_BYTES instead of OOMing.
        let huge = store.read_area(area::DATA_BLOCK, 1, u32::MAX - 2, u32::MAX);
        assert!(huge.len() <= MAX_READ_BYTES);
    }
}
