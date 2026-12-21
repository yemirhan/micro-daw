//! iOS `AVAudioSession` configuration and lifecycle notifications.
//!
//! On iOS (`target_os = "ios"`), Core Audio streams opened through `cpal` require an active
//! `AVAudioSession` configured for playback (or duplex `PlayAndRecord` while microphone / audio
//! interface input is active), plus `NSNotificationCenter` observers for interruptions, route
//! changes (headphones unplugged, Bluetooth/AirPlay/USB audio device connected), and media
//! services resets.
//!
//! On non-iOS targets every function in this module is a safe no-op (`reopen_generation()` always
//! returns `0` and `take_stop_transport_requested()` always returns `false`).

/// Clamp and convert a preferred buffer frame count + sample rate into an iOS
/// `AVAudioSession` preferred I/O buffer duration in seconds (`1 ms ..= 50 ms`).
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn preferred_buffer_duration_secs(frames: u32, sample_rate: f64) -> f64 {
    (frames as f64 / sample_rate.max(8000.0)).clamp(0.001, 0.05)
}

/// Ensure the process's `AVAudioSession` is configured for playback, activated, and observing
/// interruptions, route changes, and media-services resets. Idempotent; safe to call multiple
/// times from any thread.
pub fn ensure_playback_session() {
    imp::ensure_playback_session();
}

/// Switch the `AVAudioSession` between duplex `PlayAndRecord` (`wanted == true`, measurement mode
/// with speaker / Bluetooth A2DP / AirPlay routing) and `Playback` (`wanted == false`).
pub fn set_input_wanted(wanted: bool) {
    imp::set_input_wanted(wanted);
}

/// Hint the preferred I/O buffer duration (`frames / sample_rate`, clamped to `1..=50 ms`) to
/// `AVAudioSession`.
pub fn set_preferred_buffer_frames(frames: u32, sample_rate: f64) {
    imp::set_preferred_buffer_frames(frames, sample_rate);
}

/// Monotonic generation counter bumped whenever the audio session indicates active `cpal`
/// streams should be reopened (interruption ended, route change, or media services reset).
pub fn reopen_generation() -> u64 {
    imp::reopen_generation()
}

/// Returns `true` once after an old audio output route becomes unavailable (for example, wired
/// headphones unplugged) so the app can stop transport per iOS Human Interface Guidelines.
pub fn take_stop_transport_requested() -> bool {
    imp::take_stop_transport_requested()
}

#[cfg(not(target_os = "ios"))]
mod imp {
    pub fn ensure_playback_session() {}

    pub fn set_input_wanted(_wanted: bool) {}

    pub fn set_preferred_buffer_frames(_frames: u32, _sample_rate: f64) {}

    pub fn reopen_generation() -> u64 {
        0
    }

    pub fn take_stop_transport_requested() -> bool {
        false
    }
}

#[cfg(target_os = "ios")]
mod imp {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr::{self, NonNull};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Once, OnceLock};

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
    use objc2_foundation::{
        NSError, NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol, NSString,
    };
    use parking_lot::Mutex;

    use super::preferred_buffer_duration_secs;

    const DEFAULT_PREFERRED_SAMPLE_RATE: f64 = 48_000.0;
    const DEFAULT_PREFERRED_IO_BUFFER_DURATION: f64 = 256.0 / DEFAULT_PREFERRED_SAMPLE_RATE;

    /// `AVAudioSessionCategoryOptionDefaultToSpeaker` (`1 << 3`).
    const OPTION_DEFAULT_TO_SPEAKER: usize = 0x8;
    /// `AVAudioSessionCategoryOptionAllowBluetoothA2DP` (`1 << 5`).
    const OPTION_ALLOW_BLUETOOTH_A2DP: usize = 0x20;
    /// `AVAudioSessionCategoryOptionAllowAirPlay` (`1 << 6`).
    const OPTION_ALLOW_AIRPLAY: usize = 0x40;
    const PLAY_AND_RECORD_OPTIONS: usize =
        OPTION_DEFAULT_TO_SPEAKER | OPTION_ALLOW_BLUETOOTH_A2DP | OPTION_ALLOW_AIRPLAY;

    /// `AVAudioSessionInterruptionTypeEnded`.
    const INTERRUPTION_TYPE_ENDED: usize = 0;

    /// `AVAudioSessionRouteChangeReason` values.
    const ROUTE_CHANGE_NEW_DEVICE_AVAILABLE: usize = 1;
    const ROUTE_CHANGE_OLD_DEVICE_UNAVAILABLE: usize = 2;
    const ROUTE_CHANGE_CATEGORY_CHANGE: usize = 3;
    const ROUTE_CHANGE_OVERRIDE: usize = 4;
    const ROUTE_CHANGE_WAKE_FROM_SLEEP: usize = 6;
    const ROUTE_CHANGE_CONFIGURATION_CHANGE: usize = 8;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVAudioSessionCategoryPlayback: *const NSString;
        static AVAudioSessionCategoryPlayAndRecord: *const NSString;
        static AVAudioSessionModeDefault: *const NSString;
        static AVAudioSessionModeMeasurement: *const NSString;
        static AVAudioSessionInterruptionNotification: *const NSString;
        static AVAudioSessionInterruptionTypeKey: *const NSString;
        static AVAudioSessionRouteChangeNotification: *const NSString;
        static AVAudioSessionRouteChangeReasonKey: *const NSString;
        static AVAudioSessionMediaServicesWereResetNotification: *const NSString;
    }

    static INIT: Once = Once::new();
    static SESSION_LOCK: Mutex<()> = Mutex::new(());
    static INPUT_WANTED: AtomicBool = AtomicBool::new(false);
    static REOPEN_GEN: AtomicU64 = AtomicU64::new(0);
    static STOP_TRANSPORT: AtomicBool = AtomicBool::new(false);
    static PREFERRED_IO_BUFFER_DURATION_BITS: AtomicU64 =
        AtomicU64::new(DEFAULT_PREFERRED_IO_BUFFER_DURATION.to_bits());

    struct ObserverTokens(#[allow(dead_code)] Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>);

    // SAFETY: Observer tokens are stored once for the process lifetime and never accessed or
    // dropped after registration.
    unsafe impl Send for ObserverTokens {}
    unsafe impl Sync for ObserverTokens {}

    static OBSERVERS: OnceLock<ObserverTokens> = OnceLock::new();

    pub fn ensure_playback_session() {
        INIT.call_once(|| {
            {
                let _guard = SESSION_LOCK.lock();
                apply_full_session(INPUT_WANTED.load(Ordering::Acquire));
            }
            register_observers();
        });
    }

    pub fn set_input_wanted(wanted: bool) {
        ensure_playback_session();
        let _guard = SESSION_LOCK.lock();
        if INPUT_WANTED.swap(wanted, Ordering::AcqRel) == wanted {
            return;
        }
        apply_category_and_activate(wanted);
    }

    pub fn set_preferred_buffer_frames(frames: u32, sample_rate: f64) {
        let secs = preferred_buffer_duration_secs(frames, sample_rate);
        PREFERRED_IO_BUFFER_DURATION_BITS.store(secs.to_bits(), Ordering::Release);
        ensure_playback_session();
        let _guard = SESSION_LOCK.lock();
        apply_preferred_buffer_duration(secs);
    }

    pub fn reopen_generation() -> u64 {
        REOPEN_GEN.load(Ordering::Acquire)
    }

    pub fn take_stop_transport_requested() -> bool {
        STOP_TRANSPORT.swap(false, Ordering::AcqRel)
    }

    fn shared_session() -> Option<Retained<AnyObject>> {
        let cls = AnyClass::get(c"AVAudioSession")?;
        // SAFETY: `[AVAudioSession sharedInstance]` returns the process-lifetime singleton.
        unsafe { msg_send![cls, sharedInstance] }
    }

    unsafe fn log_error(context: &str, err: *mut NSError) {
        // SAFETY: Caller passes an `NSError *` populated inside an active autorelease pool.
        if let Some(err) = unsafe { err.as_ref() } {
            let desc = err.localizedDescription();
            eprintln!("mdaw-audio-host: AVAudioSession {context} failed: {desc}");
        } else {
            eprintln!("mdaw-audio-host: AVAudioSession {context} failed (unknown error)");
        }
    }

    unsafe fn apply_category(session: &AnyObject, input_wanted: bool) {
        // SAFETY: `AVAudioSessionCategory*` and `AVAudioSessionMode*` are immutable static
        // `NSString *` constants exported by AVFoundation.
        let (category, mode, options) = unsafe {
            if input_wanted {
                (
                    AVAudioSessionCategoryPlayAndRecord,
                    AVAudioSessionModeMeasurement,
                    PLAY_AND_RECORD_OPTIONS,
                )
            } else {
                (
                    AVAudioSessionCategoryPlayback,
                    AVAudioSessionModeDefault,
                    0usize,
                )
            }
        };
        let mut err: *mut NSError = ptr::null_mut();
        // SAFETY: Selector signature matches `-[AVAudioSession setCategory:mode:options:error:]`.
        let ok: bool = unsafe {
            msg_send![
                session,
                setCategory: category,
                mode: mode,
                options: options,
                error: &raw mut err
            ]
        };
        if !ok {
            unsafe { log_error("setCategory:mode:options:error:", err) };
        }
    }

    unsafe fn apply_preferences(session: &AnyObject, buffer_duration_secs: f64) {
        let mut rate_err: *mut NSError = ptr::null_mut();
        // SAFETY: Selector signature matches `-[AVAudioSession setPreferredSampleRate:error:]`.
        let rate_ok: bool = unsafe {
            msg_send![
                session,
                setPreferredSampleRate: DEFAULT_PREFERRED_SAMPLE_RATE,
                error: &raw mut rate_err
            ]
        };
        if !rate_ok {
            unsafe { log_error("setPreferredSampleRate:error:", rate_err) };
        }

        let mut buf_err: *mut NSError = ptr::null_mut();
        // SAFETY: Selector signature matches `-[AVAudioSession setPreferredIOBufferDuration:error:]`.
        let buf_ok: bool = unsafe {
            msg_send![
                session,
                setPreferredIOBufferDuration: buffer_duration_secs,
                error: &raw mut buf_err
            ]
        };
        if !buf_ok {
            unsafe { log_error("setPreferredIOBufferDuration:error:", buf_err) };
        }
    }

    unsafe fn activate_session(session: &AnyObject) {
        let mut err: *mut NSError = ptr::null_mut();
        // SAFETY: Selector signature matches `-[AVAudioSession setActive:error:]`.
        let ok: bool = unsafe { msg_send![session, setActive: true, error: &raw mut err] };
        if !ok {
            unsafe { log_error("setActive:YES error:", err) };
        }
    }

    /// Unlock all hardware channels on multi-channel USB audio interfaces (e.g. 4-in/4-out).
    /// Must be called after the session is active so `maximum*NumberOfChannels` reflects the
    /// active hardware route.
    unsafe fn apply_preferred_channels(session: &AnyObject, input_wanted: bool) {
        let max_out: isize = unsafe { msg_send![session, maximumOutputNumberOfChannels] };
        if max_out > 2 {
            let mut err: *mut NSError = ptr::null_mut();
            let ok: bool = unsafe {
                msg_send![
                    session,
                    setPreferredOutputNumberOfChannels: max_out,
                    error: &raw mut err
                ]
            };
            if !ok {
                unsafe { log_error("setPreferredOutputNumberOfChannels:error:", err) };
            }
        }
        if input_wanted {
            let max_in: isize = unsafe { msg_send![session, maximumInputNumberOfChannels] };
            if max_in > 2 {
                let mut err: *mut NSError = ptr::null_mut();
                let ok: bool = unsafe {
                    msg_send![
                        session,
                        setPreferredInputNumberOfChannels: max_in,
                        error: &raw mut err
                    ]
                };
                if !ok {
                    unsafe { log_error("setPreferredInputNumberOfChannels:error:", err) };
                }
            }
        }
    }

    fn apply_full_session(input_wanted: bool) {
        autoreleasepool(|_| {
            let Some(session) = shared_session() else {
                return;
            };
            let buf_secs =
                f64::from_bits(PREFERRED_IO_BUFFER_DURATION_BITS.load(Ordering::Acquire));
            // SAFETY: `session` is the live `AVAudioSession` singleton inside an autorelease pool.
            unsafe {
                apply_category(&session, input_wanted);
                apply_preferences(&session, buf_secs);
                activate_session(&session);
                apply_preferred_channels(&session, input_wanted);
            }
        });
    }

    fn apply_category_and_activate(input_wanted: bool) {
        autoreleasepool(|_| {
            let Some(session) = shared_session() else {
                return;
            };
            // SAFETY: `session` is the live `AVAudioSession` singleton inside an autorelease pool.
            unsafe {
                apply_category(&session, input_wanted);
                activate_session(&session);
                apply_preferred_channels(&session, input_wanted);
            }
        });
    }

    fn apply_preferred_buffer_duration(secs: f64) {
        autoreleasepool(|_| {
            let Some(session) = shared_session() else {
                return;
            };
            let mut err: *mut NSError = ptr::null_mut();
            // SAFETY: Selector signature matches
            // `-[AVAudioSession setPreferredIOBufferDuration:error:]`.
            let ok: bool = unsafe {
                msg_send![
                    &*session,
                    setPreferredIOBufferDuration: secs,
                    error: &raw mut err
                ]
            };
            if !ok {
                unsafe { log_error("setPreferredIOBufferDuration:error:", err) };
            }
        });
    }

    fn reactivate_session() {
        autoreleasepool(|_| {
            let Some(session) = shared_session() else {
                return;
            };
            // SAFETY: `session` is the live `AVAudioSession` singleton inside an autorelease pool.
            unsafe {
                activate_session(&session);
            }
        });
    }

    unsafe fn notification_uint(
        note: NonNull<NSNotification>,
        key: *const NSString,
    ) -> Option<usize> {
        if key.is_null() {
            return None;
        }
        // SAFETY: Caller passes a live `NSNotification` from `NSNotificationCenter`.
        let info = unsafe { note.as_ref() }.userInfo()?;
        // SAFETY: `key` is a valid non-null `NSString *` constant from AVFoundation.
        let key_obj = unsafe { &*key.cast::<AnyObject>() };
        let val = info.objectForKey(key_obj)?;
        let num = val.downcast::<NSNumber>().ok()?;
        Some(num.unsignedIntegerValue())
    }

    fn register_observers() {
        autoreleasepool(|_| {
            let center = NSNotificationCenter::defaultCenter();
            let mut tokens = Vec::with_capacity(3);

            // Interruption notification: when an interruption ends, reactivate and reopen streams.
            {
                let block = RcBlock::new(|note: NonNull<NSNotification>| {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        // SAFETY: `AVAudioSessionInterruptionTypeKey` is an immutable static
                        // `NSString *` exported by AVFoundation.
                        let kind =
                            unsafe { notification_uint(note, AVAudioSessionInterruptionTypeKey) };
                        if kind == Some(INTERRUPTION_TYPE_ENDED) {
                            {
                                let _guard = SESSION_LOCK.lock();
                                reactivate_session();
                            }
                            REOPEN_GEN.fetch_add(1, Ordering::AcqRel);
                        }
                    }));
                });
                // SAFETY: `AVAudioSessionInterruptionNotification` is an immutable static
                // `NSString *`, and the block only touches thread-safe statics.
                if let Some(name) = unsafe { AVAudioSessionInterruptionNotification.as_ref() } {
                    let tok = unsafe {
                        center.addObserverForName_object_queue_usingBlock(
                            Some(name),
                            None,
                            None,
                            &block,
                        )
                    };
                    tokens.push(tok);
                }
            }

            // Route change notification: ignore our own CategoryChange (`3`); stop transport on
            // OldDeviceUnavailable (`2`); request reopen on hardware / override / wake / config
            // changes.
            {
                let block = RcBlock::new(|note: NonNull<NSNotification>| {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        // SAFETY: `AVAudioSessionRouteChangeReasonKey` is an immutable static
                        // `NSString *` exported by AVFoundation.
                        let reason =
                            unsafe { notification_uint(note, AVAudioSessionRouteChangeReasonKey) };
                        match reason {
                            Some(ROUTE_CHANGE_CATEGORY_CHANGE) => {}
                            Some(ROUTE_CHANGE_OLD_DEVICE_UNAVAILABLE) => {
                                STOP_TRANSPORT.store(true, Ordering::Release);
                                REOPEN_GEN.fetch_add(1, Ordering::AcqRel);
                            }
                            Some(
                                ROUTE_CHANGE_NEW_DEVICE_AVAILABLE
                                | ROUTE_CHANGE_OVERRIDE
                                | ROUTE_CHANGE_WAKE_FROM_SLEEP
                                | ROUTE_CHANGE_CONFIGURATION_CHANGE,
                            ) => {
                                {
                                    let _guard = SESSION_LOCK.lock();
                                    autoreleasepool(|_| {
                                        if let Some(session) = shared_session() {
                                            unsafe {
                                                apply_preferred_channels(
                                                    &session,
                                                    INPUT_WANTED.load(Ordering::Acquire),
                                                );
                                            }
                                        }
                                    });
                                }
                                REOPEN_GEN.fetch_add(1, Ordering::AcqRel);
                            }
                            _ => {}
                        }
                    }));
                });
                // SAFETY: `AVAudioSessionRouteChangeNotification` is an immutable static
                // `NSString *`, and the block only touches thread-safe atomics.
                if let Some(name) = unsafe { AVAudioSessionRouteChangeNotification.as_ref() } {
                    let tok = unsafe {
                        center.addObserverForName_object_queue_usingBlock(
                            Some(name),
                            None,
                            None,
                            &block,
                        )
                    };
                    tokens.push(tok);
                }
            }

            // Media services reset: re-apply category, preferences, reactivate, and reopen.
            {
                let block = RcBlock::new(|_note: NonNull<NSNotification>| {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        {
                            let _guard = SESSION_LOCK.lock();
                            apply_full_session(INPUT_WANTED.load(Ordering::Acquire));
                        }
                        REOPEN_GEN.fetch_add(1, Ordering::AcqRel);
                    }));
                });
                // SAFETY: `AVAudioSessionMediaServicesWereResetNotification` is an immutable
                // static `NSString *`, and the block only touches thread-safe statics.
                if let Some(name) =
                    unsafe { AVAudioSessionMediaServicesWereResetNotification.as_ref() }
                {
                    let tok = unsafe {
                        center.addObserverForName_object_queue_usingBlock(
                            Some(name),
                            None,
                            None,
                            &block,
                        )
                    };
                    tokens.push(tok);
                }
            }

            let _ = OBSERVERS.set(ObserverTokens(tokens));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_buffer_duration_clamps_to_safe_ios_bounds() {
        let d = preferred_buffer_duration_secs(256, 48_000.0);
        assert!((d - (256.0 / 48_000.0)).abs() < 1e-9);
        assert_eq!(preferred_buffer_duration_secs(1, 48_000.0), 0.001);
        assert_eq!(preferred_buffer_duration_secs(10_000, 48_000.0), 0.05);
        // Zero/tiny sample rate floors at 8000 Hz so it never divides by zero.
        assert_eq!(preferred_buffer_duration_secs(256, 0.0), 256.0 / 8000.0);
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn non_ios_stubs_are_safe_noops() {
        ensure_playback_session();
        set_input_wanted(true);
        set_input_wanted(false);
        set_preferred_buffer_frames(256, 48_000.0);
        assert_eq!(reopen_generation(), 0);
        assert!(!take_stop_transport_requested());
    }
}
