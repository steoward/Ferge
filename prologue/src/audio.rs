//! Streaming software audio mixer with a `winmm` `waveOut` output.
//!
//! `ow-audio` owns the mixer (voice management, resampling, 3D panning and
//! attenuation, WAV decoding); this module only owns the game-facing sound
//! catalogue and the Windows output stream that pulls mixed buffers. On a
//! machine without a sound device everything degrades to silence and the game
//! keeps running.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ow_audio::{wav, AudioConfig, AudioSystem, ChannelGroup, PlaybackMode};
use ow_math::Vec3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    Pistol,
    Rifle,
    Explosion,
    Alarm,
    Wind,
    Cash,
    Impact,
    Siren,
    TrainHorn,
    TrainCrash,
}

impl Sound {
    pub fn file_name(self) -> &'static str {
        match self {
            Sound::Pistol => "pistol.wav",
            Sound::Rifle => "rifle.wav",
            Sound::Explosion => "explosion.wav",
            Sound::Alarm => "alarm.wav",
            Sound::Wind => "wind.wav",
            Sound::Cash => "cash.wav",
            Sound::Impact => "impact.wav",
            Sound::Siren => "siren.wav",
            Sound::TrainHorn => "train_horn.wav",
            Sound::TrainCrash => "train_crash.wav",
        }
    }

    pub fn is_loop(self) -> bool {
        matches!(self, Sound::Alarm | Sound::Wind | Sound::Siren)
    }

    /// Distance at which the sound fades out completely, in metres.
    fn max_distance(self) -> f32 {
        match self {
            Sound::Explosion => 220.0,
            Sound::TrainCrash | Sound::TrainHorn => 260.0,
            Sound::Siren => 160.0,
            Sound::Rifle => 90.0,
            Sound::Pistol => 70.0,
            Sound::Alarm => 80.0,
            Sound::Impact => 60.0,
            Sound::Cash => 35.0,
            Sound::Wind => 0.0,
        }
    }

    /// Mixer bus this sound feeds.
    fn group(self) -> ChannelGroup {
        match self {
            Sound::Wind => ChannelGroup::Ambient,
            _ => ChannelGroup::SFX,
        }
    }
}

const ALL: [Sound; 10] = [
    Sound::Pistol,
    Sound::Rifle,
    Sound::Explosion,
    Sound::Alarm,
    Sound::Wind,
    Sound::Cash,
    Sound::Impact,
    Sound::Siren,
    Sound::TrainHorn,
    Sound::TrainCrash,
];

pub struct Audio {
    root: PathBuf,
    enabled: bool,
    ids: HashMap<Sound, u32>,
    /// Loops currently running, so `play_loop` is idempotent.
    looping: HashMap<Sound, bool>,
    system: Arc<AudioSystem>,
    stream: Option<AudioStream>,
    /// Sound events requested this run (used by the smoke test log).
    pub played: Vec<&'static str>,
    /// Files that were found at startup.
    pub loaded: Vec<&'static str>,
}

impl Audio {
    /// Scans `root` for the generated WAV files. Missing files simply stay
    /// silent; nothing here can fail the game.
    pub fn new(root: &Path, enabled: bool) -> Self {
        let system = Arc::new(AudioSystem::new(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
            buffer_size: 1024,
            max_voices: 64,
            ..AudioConfig::default()
        }));

        let mut ids = HashMap::new();
        let mut loaded = Vec::new();
        for sound in ALL {
            let path = root.join(sound.file_name());
            if !path.is_file() {
                continue;
            }
            match wav::decode_wav_file(&path) {
                Ok(mut decoded) => {
                    decoded.min_distance = 1.5;
                    decoded.max_distance = sound.max_distance();
                    if sound.is_loop() {
                        decoded.playback_mode = PlaybackMode::Loop;
                    }
                    let id = system.register_sound(decoded);
                    ids.insert(sound, id);
                    loaded.push(sound.file_name());
                }
                Err(e) => eprintln!("[AUDIO] {} rejected: {}", path.display(), e),
            }
        }
        system.initialize();

        let stream = if enabled && !ids.is_empty() {
            spawn_output(system.clone())
        } else {
            None
        };

        Self {
            root: root.to_path_buf(),
            enabled,
            ids,
            looping: HashMap::new(),
            system,
            stream,
            played: Vec::new(),
            loaded,
        }
    }

    /// Audio root used by the launcher: `<assets>/audio`.
    pub fn resolve_root(assets_root: &Path) -> PathBuf {
        let candidate = assets_root.join("audio");
        if candidate.is_dir() {
            candidate
        } else {
            PathBuf::from("assets/audio")
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.stop_all();
        }
    }

    pub fn has(&self, s: Sound) -> bool {
        self.ids.contains_key(&s)
    }

    /// Updates the listener used by every positional voice.
    pub fn set_listener(&mut self, position: Vec3, forward: Vec3) {
        self.system.set_listener_position(position);
        self.system.set_listener_orientation(forward, Vec3::UP);
    }

    pub fn set_master_volume(&mut self, volume: f32) {
        self.system.set_master_volume(volume);
    }

    /// Plays a one-shot sound in 2D. Returns false when the file is missing.
    pub fn play(&mut self, s: Sound) -> bool {
        self.play_at(s, None)
    }

    /// Plays a one-shot at a world position (3D attenuation and panning).
    pub fn play_at(&mut self, s: Sound, position: Option<Vec3>) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(&id) = self.ids.get(&s) else {
            return false;
        };
        self.played.push(s.file_name());
        self.system.play_sound_on(id, position, s.group())
    }

    /// Starts a looping bed (wind, alarm, siren). Repeated calls are no-ops.
    pub fn play_loop(&mut self, s: Sound) -> bool {
        self.play_loop_at(s, None)
    }

    pub fn play_loop_at(&mut self, s: Sound, position: Option<Vec3>) -> bool {
        if !self.enabled || self.looping.get(&s).copied().unwrap_or(false) {
            return false;
        }
        let Some(&id) = self.ids.get(&s) else {
            return false;
        };
        if self
            .system
            .play_looping_sound_on(id, position, s.group())
        {
            self.looping.insert(s, true);
            self.played.push(s.file_name());
            true
        } else {
            false
        }
    }

    /// Moves an active loop (for example the siren following the police car).
    pub fn set_loop_position(&mut self, s: Sound, position: Vec3) {
        if !self.looping.get(&s).copied().unwrap_or(false) {
            return;
        }
        if let Some(&id) = self.ids.get(&s) {
            self.system.set_sound_position(id, Some(position));
        }
    }

    pub fn stop_loop(&mut self, s: Sound) {
        if !self.looping.get(&s).copied().unwrap_or(false) {
            return;
        }
        self.looping.insert(s, false);
        if let Some(&id) = self.ids.get(&s) {
            self.system.stop_sound(id);
        }
    }

    pub fn stop_all(&mut self) {
        for v in self.looping.values_mut() {
            *v = false;
        }
        self.system.stop_all();
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// One-line summary for the startup log.
    pub fn report(&self) -> String {
        if self.loaded.is_empty() {
            format!("audio: silent (no WAV files in {})", self.root.display())
        } else {
            format!(
                "audio: {} of {} sounds loaded from {} ({} voices mixed)",
                self.loaded.len(),
                ALL.len(),
                self.root.display(),
                self.system.config().max_voices
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Output stream
// ---------------------------------------------------------------------------

struct AudioStream {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_output(system: Arc<AudioSystem>) -> Option<AudioStream> {
    #[cfg(windows)]
    {
        waveout::spawn(system)
    }
    #[cfg(not(windows))]
    {
        let _ = system;
        None
    }
}

#[cfg(windows)]
mod waveout {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use ow_audio::AudioSystem;

    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WAVE_FORMAT_PCM: u16 = 1;
    const CALLBACK_NULL: u32 = 0;
    const WHDR_DONE: u32 = 0x0000_0001;
    const WHDR_PREPARED: u32 = 0x0000_0002;
    const WHDR_INQUEUE: u32 = 0x0000_0010;
    const FRAMES: usize = 1024;
    const BUFFERS: usize = 4;

    type WaveOutHandle = *mut c_void;

    #[repr(C)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    extern "system" {
        fn waveOutGetNumDevs() -> u32;
        fn waveOutOpen(
            phwo: *mut WaveOutHandle,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveOutPrepareHeader(hwo: WaveOutHandle, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutUnprepareHeader(hwo: WaveOutHandle, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutWrite(hwo: WaveOutHandle, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutReset(hwo: WaveOutHandle) -> u32;
        fn waveOutClose(hwo: WaveOutHandle) -> u32;
    }

    struct Block {
        data: Vec<i16>,
        header: WaveHdr,
    }

    impl Block {
        fn new(frames: usize, channels: u16) -> Self {
            let mut data = vec![0i16; frames * channels as usize];
            let header = WaveHdr {
                lp_data: data.as_mut_ptr() as *mut u8,
                dw_buffer_length: (data.len() * 2) as u32,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: null_mut(),
                reserved: 0,
            };
            Self { data, header }
        }

        fn fill(&mut self, mixed: &[f32]) {
            for (dst, src) in self.data.iter_mut().zip(mixed) {
                *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
            }
        }
    }

    pub fn spawn(system: Arc<AudioSystem>) -> Option<super::AudioStream> {
        unsafe {
            if waveOutGetNumDevs() == 0 {
                return None;
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = std::thread::Builder::new()
            .name("ferge-audio".into())
            .spawn(move || run(system, stop_thread))
            .ok()?;
        Some(super::AudioStream {
            stop,
            handle: Some(handle),
        })
    }

    fn run(system: Arc<AudioSystem>, stop: Arc<AtomicBool>) {
        let config = system.config();
        let channels = config.channels.max(1);
        let sample_rate = config.sample_rate.max(8000);
        let format = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: channels,
            n_samples_per_sec: sample_rate,
            n_avg_bytes_per_sec: sample_rate * channels as u32 * 2,
            n_block_align: channels * 2,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut device: WaveOutHandle = null_mut();
        let rc = unsafe { waveOutOpen(&mut device, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) };
        if rc != 0 {
            eprintln!("[AUDIO] waveOutOpen failed ({rc}); output disabled");
            return;
        }

        let mut blocks: Vec<Block> = (0..BUFFERS).map(|_| Block::new(FRAMES, channels)).collect();
        let header_size = std::mem::size_of::<WaveHdr>() as u32;
        for block in blocks.iter_mut() {
            unsafe {
                waveOutPrepareHeader(device, &mut block.header, header_size);
            }
        }

        let mut mixed = vec![0f32; FRAMES * channels as usize];
        while !stop.load(Ordering::Relaxed) {
            for block in blocks.iter_mut() {
                let flags = block.header.dw_flags;
                if flags & WHDR_PREPARED != 0 && flags & WHDR_INQUEUE == 0 {
                    system.mix_interleaved(&mut mixed);
                    block.fill(&mixed);
                    block.header.dw_flags &= !WHDR_DONE;
                    block.header.dw_buffer_length = (block.data.len() * 2) as u32;
                    unsafe {
                        waveOutWrite(device, &mut block.header, header_size);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        unsafe {
            waveOutReset(device);
            for block in blocks.iter_mut() {
                waveOutUnprepareHeader(device, &mut block.header, header_size);
            }
            waveOutClose(device);
        }
    }
}
