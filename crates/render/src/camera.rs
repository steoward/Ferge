use ow_math::{Mat4, Vec2, Vec3, Vec4};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CameraType {
    Perspective,
    Orthographic,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    /// Width divided by height.
    ///
    /// A zero height (an empty or not-yet-sized viewport) would otherwise
    /// produce infinity or NaN and poison the projection matrix, so it falls
    /// back to a square aspect ratio.
    pub fn aspect_ratio(&self) -> f32 {
        if self.height == 0 {
            1.0
        } else {
            self.width as f32 / self.height as f32
        }
    }
}

#[derive(Debug, Clone)]
pub struct Camera {
    pub camera_type: CameraType,
    pub position: Vec3,
    pub rotation: ow_math::Quat,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
    pub ortho_left: f32,
    pub ortho_right: f32,
    pub ortho_bottom: f32,
    pub ortho_top: f32,
    pub viewport: Viewport,
    pub view_matrix: Mat4,
    pub projection_matrix: Mat4,
    pub view_projection_matrix: Mat4,
}

impl Camera {
    pub fn new_perspective(position: Vec3, fov_y: f32, near: f32, far: f32) -> Self {
        Self {
            camera_type: CameraType::Perspective,
            position,
            rotation: ow_math::Quat::IDENTITY,
            fov_y,
            near,
            far,
            ortho_left: -1.0,
            ortho_right: 1.0,
            ortho_bottom: -1.0,
            ortho_top: 1.0,
            viewport: Viewport::new(0, 0, 1920, 1080),
            view_matrix: Mat4::identity(),
            projection_matrix: Mat4::identity(),
            view_projection_matrix: Mat4::identity(),
        }
    }

    pub fn new_orthographic(
        position: Vec3,
        left: f32,
        right: f32,
        bottom: f32,
        top: f32,
        near: f32,
        far: f32,
    ) -> Self {
        Self {
            camera_type: CameraType::Orthographic,
            position,
            rotation: ow_math::Quat::IDENTITY,
            fov_y: 0.0,
            near,
            far,
            ortho_left: left,
            ortho_right: right,
            ortho_bottom: bottom,
            ortho_top: top,
            viewport: Viewport::new(0, 0, 1920, 1080),
            view_matrix: Mat4::identity(),
            projection_matrix: Mat4::identity(),
            view_projection_matrix: Mat4::identity(),
        }
    }

    pub fn update(&mut self) {
        self.update_view_matrix();
        self.update_projection_matrix();
        self.view_projection_matrix = self.projection_matrix * self.view_matrix;
    }

    fn update_view_matrix(&mut self) {
        let target = self.position + self.rotation.rotate_vector(Vec3::FORWARD);
        let up = self.rotation.rotate_vector(Vec3::UP);
        self.view_matrix = Mat4::look_at(self.position, target, up);
    }

    fn update_projection_matrix(&mut self) {
        match self.camera_type {
            CameraType::Perspective => {
                self.projection_matrix = Mat4::perspective(
                    self.fov_y,
                    self.viewport.aspect_ratio(),
                    self.near,
                    self.far,
                );
            }
            CameraType::Orthographic => {
                self.projection_matrix = Mat4::orthographic(
                    self.ortho_left,
                    self.ortho_right,
                    self.ortho_bottom,
                    self.ortho_top,
                    self.near,
                    self.far,
                );
            }
        }
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }

    /// Unprojects a screen position plus NDC depth back into world space.
    ///
    /// This is the inverse of [`Self::world_to_screen`] (which discards depth):
    /// the view-projection matrix is inverted before the transform. If the
    /// matrix is singular or the viewport is empty the camera position is
    /// returned instead of a non-finite point.
    pub fn screen_to_world(&self, screen_pos: Vec2, depth: f32) -> Vec3 {
        if self.viewport.width == 0 || self.viewport.height == 0 {
            return self.position;
        }
        let ndc_x = (screen_pos.x / self.viewport.width as f32) * 2.0 - 1.0;
        let ndc_y = 1.0 - (screen_pos.y / self.viewport.height as f32) * 2.0;

        match self.view_projection_matrix.inverse() {
            Some(inv_vp) => inv_vp.transform_point(Vec3::new(ndc_x, ndc_y, depth)),
            None => self.position,
        }
    }

    /// Projects a world position to screen coordinates.
    ///
    /// A point exactly on the camera plane has `w == 0`; dividing by it would
    /// produce non-finite coordinates, so it maps to the viewport origin.
    pub fn world_to_screen(&self, world_pos: Vec3) -> Vec2 {
        let clip = self.view_projection_matrix
            * Vec4::new(world_pos.x, world_pos.y, world_pos.z, 1.0);
        if !clip.w.is_finite() || clip.w.abs() <= f32::EPSILON {
            return Vec2::ZERO;
        }
        let ndc = clip.xyz() / clip.w;
        let screen_x = (ndc.x + 1.0) * 0.5 * self.viewport.width as f32;
        let screen_y = (1.0 - ndc.y) * 0.5 * self.viewport.height as f32;
        Vec2::new(screen_x, screen_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_camera() -> Camera {
        let mut camera = Camera::new_perspective(
            Vec3::new(3.0, 4.0, 5.0),
            60f32.to_radians(),
            0.1,
            100.0,
        );
        camera.update();
        camera
    }

    #[test]
    fn test_zero_height_viewport_keeps_projection_finite() {
        let viewport = Viewport::new(0, 0, 1920, 0);
        assert_eq!(viewport.aspect_ratio(), 1.0);
        assert!(viewport.aspect_ratio().is_finite());

        let mut camera = test_camera();
        camera.set_viewport(viewport);
        camera.update();
        for value in camera.projection_matrix.m {
            assert!(value.is_finite(), "projection must stay finite: {value}");
        }
        for value in camera.view_projection_matrix.m {
            assert!(value.is_finite(), "view-projection must stay finite: {value}");
        }
    }

    #[test]
    fn test_screen_to_world_round_trips_world_to_screen() {
        let camera = test_camera();
        // Points in front of the camera (it looks down -Z from its position).
        for world in [
            Vec3::new(3.0, 4.0, -3.0),
            Vec3::new(1.5, 6.0, 0.0),
            Vec3::new(4.0, 3.5, 4.5),
        ] {
            let screen = camera.world_to_screen(world);
            assert!(screen.x.is_finite() && screen.y.is_finite());

            let clip = camera.view_projection_matrix * Vec4::new(world.x, world.y, world.z, 1.0);
            let ndc_depth = clip.z / clip.w;
            let unprojected = camera.screen_to_world(screen, ndc_depth);
            let error = (unprojected - world).length();
            assert!(
                error < 1e-3,
                "round trip drifted by {error} for {world:?} -> {screen:?} -> {unprojected:?}"
            );
        }
    }

    #[test]
    fn test_screen_to_world_falls_back_to_camera_position() {
        let mut camera = test_camera();
        // Singular view-projection: no inverse exists.
        camera.view_projection_matrix = Mat4 { m: [0.0; 16] };
        assert_eq!(camera.screen_to_world(Vec2::new(10.0, 20.0), 0.5), camera.position);

        // Empty viewport: no well-defined screen mapping either.
        let mut camera = test_camera();
        camera.set_viewport(Viewport::new(0, 0, 0, 0));
        assert_eq!(camera.screen_to_world(Vec2::new(10.0, 20.0), 0.5), camera.position);
    }

    #[test]
    fn test_world_to_screen_guards_the_plane_at_infinity() {
        let camera = test_camera();
        // A point on the camera plane has clip.w == 0.
        let screen = camera.world_to_screen(camera.position);
        assert!(screen.x.is_finite() && screen.y.is_finite());
        assert_eq!(screen, Vec2::ZERO);

        // Non-finite input must not produce a non-finite screen position.
        let screen = camera.world_to_screen(Vec3::new(f32::NAN, 0.0, 0.0));
        assert!(screen.x.is_finite() && screen.y.is_finite());
    }
}
