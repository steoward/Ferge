use parking_lot::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelGroup {
    Master,
    Music,
    SFX,
    Voice,
    Ambient,
    UI,
}

#[derive(Debug, Clone)]
pub struct AudioChannel {
    pub name: String,
    pub group: ChannelGroup,
    pub volume: f32,
    pub pitch: f32,
    pub is_muted: bool,
    pub is_solo: bool,
    pub pan: f32,
}

impl AudioChannel {
    pub fn new(name: impl Into<String>, group: ChannelGroup) -> Self {
        Self {
            name: name.into(),
            group,
            volume: 1.0,
            pitch: 1.0,
            is_muted: false,
            is_solo: false,
            pan: 0.0,
        }
    }

    pub fn with_volume(mut self, volume: f32) -> Self {
        self.set_volume(volume);
        self
    }

    pub fn with_pitch(mut self, pitch: f32) -> Self {
        self.set_pitch(pitch);
        self
    }

    pub fn with_muted(mut self, muted: bool) -> Self {
        self.is_muted = muted;
        self
    }

    pub fn with_solo(mut self, solo: bool) -> Self {
        self.is_solo = solo;
        self
    }

    pub fn with_pan(mut self, pan: f32) -> Self {
        self.pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
        self
    }

    /// Clamps to `0..=1`; non-finite values silence the channel.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Sanitises to a finite, positive pitch (see [`crate::Sound::sanitize_pitch`]).
    pub fn set_pitch(&mut self, pitch: f32) {
        self.pitch = crate::sound::Sound::sanitize_pitch(pitch);
    }

    pub fn mute(&mut self) {
        self.is_muted = true;
    }

    pub fn unmute(&mut self) {
        self.is_muted = false;
    }

    pub fn solo(&mut self) {
        self.is_solo = true;
    }

    pub fn unsolo(&mut self) {
        self.is_solo = false;
    }

    /// Whether the channel currently produces any sound.
    ///
    /// Derived from [`Self::get_effective_volume`] so the two public queries
    /// can never disagree: a raw non-finite `volume` (for example `+inf`) is
    /// silent here exactly as it is there.
    pub fn is_audible(&self) -> bool {
        self.get_effective_volume() > 0.0
    }

    /// Effective volume in `0..=1`: zero when muted, otherwise the channel
    /// volume sanitised at the point of use (the field is public, so a raw
    /// write could otherwise leak a NaN or an out-of-range gain).
    pub fn get_effective_volume(&self) -> f32 {
        if self.is_muted {
            return 0.0;
        }
        if self.volume.is_finite() {
            self.volume.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

pub struct ChannelManager {
    channels: RwLock<Vec<AudioChannel>>,
}

impl ChannelManager {
    pub fn new() -> Self {
        Self {
            channels: RwLock::new(Vec::new()),
        }
    }

    pub fn add_channel(&self, channel: AudioChannel) {
        self.channels.write().push(channel);
    }

    /// Removes the channel at `index`; an out-of-range index is ignored.
    pub fn remove_channel(&self, index: usize) {
        let mut channels = self.channels.write();
        if index < channels.len() {
            channels.remove(index);
        }
    }

    pub fn get_channel(&self, index: usize) -> Option<AudioChannel> {
        self.channels.read().get(index).cloned()
    }

    pub fn get_channels_by_group(&self, group: ChannelGroup) -> Vec<AudioChannel> {
        self.channels
            .read()
            .iter()
            .filter(|c| c.group == group)
            .cloned()
            .collect()
    }

    pub fn set_group_volume(&self, group: ChannelGroup, volume: f32) {
        for channel in self.channels.write().iter_mut() {
            if channel.group == group {
                channel.set_volume(volume);
            }
        }
    }

    pub fn mute_group(&self, group: ChannelGroup) {
        for channel in self.channels.write().iter_mut() {
            if channel.group == group {
                channel.mute();
            }
        }
    }

    pub fn unmute_group(&self, group: ChannelGroup) {
        for channel in self.channels.write().iter_mut() {
            if channel.group == group {
                channel.unmute();
            }
        }
    }

    pub fn channel_count(&self) -> usize {
        self.channels.read().len()
    }
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_volume_sanitises_raw_fields() {
        // AV2-11: `volume` is public, so a raw NaN write must not leak.
        let mut channel = AudioChannel::new("ui", ChannelGroup::UI);
        channel.volume = f32::NAN;
        assert_eq!(channel.get_effective_volume(), 0.0);
        channel.volume = 4.0;
        assert_eq!(channel.get_effective_volume(), 1.0);
        channel.volume = 0.5;
        assert_eq!(channel.get_effective_volume(), 0.5);
        channel.mute();
        assert_eq!(channel.get_effective_volume(), 0.0);
    }

    #[test]
    fn audible_agrees_with_the_effective_volume_for_raw_fields() {
        let mut channel = AudioChannel::new("ui", ChannelGroup::UI);
        // A raw `+inf` used to be "audible" while its effective volume was 0.
        channel.volume = f32::INFINITY;
        assert_eq!(channel.get_effective_volume(), 0.0);
        assert!(!channel.is_audible(), "non-finite volume is silent everywhere");

        channel.volume = 0.25;
        assert!(channel.is_audible());
        channel.mute();
        assert!(!channel.is_audible(), "mute wins over a positive volume");
        channel.unmute();
        channel.volume = 0.0;
        assert!(!channel.is_audible());
    }

    #[test]
    fn group_operations_clamp_and_scope_to_their_group() {
        let manager = ChannelManager::new();
        manager.add_channel(AudioChannel::new("music", ChannelGroup::Music));
        manager.add_channel(AudioChannel::new("sfx", ChannelGroup::SFX));

        manager.set_group_volume(ChannelGroup::SFX, 4.0);
        assert_eq!(manager.get_channel(1).unwrap().volume, 1.0);
        assert_eq!(manager.get_channel(0).unwrap().volume, 1.0, "other group untouched");

        manager.set_group_volume(ChannelGroup::SFX, f32::NAN);
        assert_eq!(manager.get_channel(1).unwrap().volume, 0.0);
        assert!(!manager.get_channel(1).unwrap().is_audible());

        manager.set_group_volume(ChannelGroup::SFX, 0.5);
        manager.mute_group(ChannelGroup::SFX);
        assert!(!manager.get_channel(1).unwrap().is_audible());
        manager.unmute_group(ChannelGroup::SFX);
        assert!(manager.get_channel(1).unwrap().is_audible());
        assert_eq!(manager.get_channels_by_group(ChannelGroup::SFX).len(), 1);
    }

    #[test]
    fn removing_an_out_of_range_channel_is_ignored() {
        let manager = ChannelManager::new();
        manager.add_channel(AudioChannel::new("ui", ChannelGroup::UI));
        manager.remove_channel(7);
        assert_eq!(manager.channel_count(), 1);
        manager.remove_channel(0);
        assert_eq!(manager.channel_count(), 0);
    }
}
