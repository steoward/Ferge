//! Intelligent World Sector & Resource Streaming Subsystem (`rage::str` clean-room).
//!
//! Provides dynamic sector-based streaming of world geometry, collision bounds,
//! textures, and high-detail models based on camera velocity, frustum cone, and distance.

use std::collections::HashMap;
use ow_math::Vec3;

/// Sector coordinates loaded and unloaded by one streaming update.
pub type SectorChanges = (Vec<(i32, i32)>, Vec<(i32, i32)>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Unloaded,
    Resident,
    PendingUnload,
}

#[derive(Debug, Clone)]
pub struct WorldSector {
    pub sector_x: i32,
    pub sector_z: i32,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub state: StreamState,
    pub lod_level: u32,
    pub priority: f32,
}

impl WorldSector {
    pub fn new(sector_x: i32, sector_z: i32, sector_size: f32) -> Self {
        let min_x = sector_x as f32 * sector_size;
        let min_z = sector_z as f32 * sector_size;
        let bounds_min = Vec3::new(min_x, -20.0, min_z);
        let bounds_max = Vec3::new(min_x + sector_size, 250.0, min_z + sector_size);

        Self {
            sector_x,
            sector_z,
            bounds_min,
            bounds_max,
            state: StreamState::Unloaded,
            lod_level: 2,
            priority: 0.0,
        }
    }

    pub fn center(&self) -> Vec3 {
        (self.bounds_min + self.bounds_max) * 0.5
    }
}

pub struct SmartStreamer {
    pub sector_size: f32,
    pub hd_distance: f32,
    pub lod1_distance: f32,
    pub cull_distance: f32,
    pub max_resident_sectors: usize,
    sectors: HashMap<(i32, i32), WorldSector>,
}

impl Default for SmartStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartStreamer {
    pub fn new() -> Self {
        Self {
            sector_size: 80.0,       // 80m x 80m city blocks
            hd_distance: 120.0,      // Full high-detail PBR within 120m
            lod1_distance: 350.0,    // Medium LOD within 350m
            cull_distance: 600.0,    // Evict beyond 600m
            max_resident_sectors: 64,
            sectors: HashMap::new(),
        }
    }

    /// Updates streaming sector states based on camera position and forward velocity.
    pub fn update(&mut self, cam_pos: Vec3, cam_forward: Vec3) -> SectorChanges {
        let center_x = (cam_pos.x / self.sector_size).floor() as i32;
        let center_z = (cam_pos.z / self.sector_size).floor() as i32;

        let radius = (self.cull_distance / self.sector_size).ceil() as i32;
        let mut to_load = Vec::new();
        let mut to_unload = Vec::new();

        // 1. Evaluate candidate sectors in view radius
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let sx = center_x + dx;
                let sz = center_z + dz;
                let sector = self.sectors.entry((sx, sz)).or_insert_with(|| {
                    WorldSector::new(sx, sz, self.sector_size)
                });

                let to_sector = sector.center() - cam_pos;
                let dist = to_sector.length();

                // Directional priority: prioritize sectors in front of camera
                let dir = to_sector.normalize();
                let dot = dir.dot(&cam_forward).max(0.0);
                let priority = (1.0 / (dist + 1.0)) * (1.0 + dot * 1.8);
                sector.priority = priority;

                if dist <= self.cull_distance {
                    if sector.state == StreamState::Unloaded {
                        sector.state = StreamState::Resident;
                        to_load.push((sx, sz));
                    }
                    sector.lod_level = if dist < self.hd_distance {
                        0 // Ultra HD LOD
                    } else if dist < self.lod1_distance {
                        1 // Medium LOD
                    } else {
                        2 // Distant Impostor LOD
                    };
                } else if sector.state == StreamState::Resident {
                    sector.state = StreamState::Unloaded;
                    to_unload.push((sx, sz));
                }
            }
        }

        (to_load, to_unload)
    }

    pub fn resident_count(&self) -> usize {
        self.sectors.values().filter(|s| s.state == StreamState::Resident).count()
    }
}
