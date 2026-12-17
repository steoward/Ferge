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
    /// A zero width or height (an empty or not-yet-sized viewport, e.g. a
    /// minimized window with one live axis) would otherwise produce `0.0`,
    /// infinity or NaN and poison the projection matrix, so it falls back to
    /// a square aspect ratio.
    pub fn aspect_ratio(&self) -> f32 {
        if self.width == 0 || self.height == 0 {
            1.0
        } else {
            self.width as f32 / self.height as f32
        }
    }
}

/// Returns `value` normalized when it is a usable direction, else `fallback`.
///
/// `Vec3::normalize` is scale-safe but returns zero and non-finite inputs
/// unchanged, so the result is validated before it is trusted as a basis.
fn direction_or(value: Vec3, fallback: Vec3) -> Vec3 {
    let normalized = value.normalize();
    let finite = normalized.x.is_finite()
        && normalized.y.is_finite()
        && normalized.z.is_finite();
    if finite && normalized.length_squared() > 0.0 {
        normalized
    } else {
        fallback
    }
}

/// Builds an orthonormal-ish `(forward, up)` pair for `Mat4::look_at`.
///
/// Both directions are sanitized, and `up` is replaced when it is parallel to
/// `forward` (the cross product `look_at` takes of them would collapse).
fn view_basis(forward: Vec3, up: Vec3) -> (Vec3, Vec3) {
    let forward = direction_or(forward, Vec3::FORWARD);
    let mut up = direction_or(up, Vec3::UP);
    if up.cross(forward).length_squared() < 1.0e-12 {
        up = if forward.y.abs() < 0.9 {
            Vec3::UP
        } else {
            Vec3::RIGHT
        };
    }
    (forward, up)
}

/// Smallest usable vertical field of view, in radians.
///
/// `Mat4::perspective` divides by `tan(fov_y / 2)`, so a zero field of view
/// divides by zero and a non-finite one propagates. The bound matches the one
/// `crate::shadow_map::frustum_slice_corners` clamps to, so a camera and the
/// cascades fitted from it agree on what "a usable lens" is.
const MIN_FOV_Y: f32 = 1.0e-3;
/// Largest usable vertical field of view, in radians (just under 180°).
const MAX_FOV_Y: f32 = std::f32::consts::PI - 1.0e-3;
/// Smallest usable near plane distance, in world units.
const MIN_NEAR: f32 = 1.0e-4;
/// Relative slack used to keep `near < far` when a caller collapses the range.
const MIN_DEPTH_RANGE: f32 = 1.0e-3;
/// Smallest orthographic extent kept by [`sanitized_ortho_box`].
const MIN_ORTHO_EXTENT: f32 = 1.0e-3;

/// Clamps lens distances into a finite, strictly increasing `near < far` range.
///
/// `near`/`far` are public fields, so a caller can leave them at zero, swap
/// them, or store a non-finite value. `Mat4::perspective` and
/// `Mat4::orthographic` divide by `far - near`: a collapsed range divides by
/// zero (and `0.0 / 0.0` gives NaN when the range and near plane are both
/// zero), which poisons every consumer of `view_projection_matrix`, including
/// the inverse `screen_to_world` unprojects through.
fn sanitized_depth_range(near: f32, far: f32) -> (f32, f32) {
    let near = if near.is_finite() { near.max(MIN_NEAR) } else { MIN_NEAR };
    let far = if far.is_finite() { far } else { near * 1.0e4 };
    (near, far.max(near * (1.0 + MIN_DEPTH_RANGE)))
}

/// Clamps a vertical field of view into `MIN_FOV_Y..=MAX_FOV_Y`.
fn sanitized_fov_y(fov_y: f32) -> f32 {
    if fov_y.is_finite() {
        fov_y.clamp(MIN_FOV_Y, MAX_FOV_Y)
    } else {
        std::f32::consts::FRAC_PI_3
    }
}

/// Orders and widens an orthographic box so both axes have a non-zero extent.
///
/// `Mat4::orthographic` divides by `right - left` and `top - bottom`; a
/// collapsed axis (the default box of a not-yet-configured camera) would give
/// an infinite scale.
fn sanitized_ortho_box(left: f32, right: f32, bottom: f32, top: f32) -> (f32, f32, f32, f32) {
    fn axis(min: f32, max: f32) -> (f32, f32) {
        let min = if min.is_finite() { min } else { -1.0 };
        let max = if max.is_finite() { max } else { 1.0 };
        let (low, high) = if max >= min { (min, max) } else { (max, min) };
        if high - low > MIN_ORTHO_EXTENT {
            (low, high)
        } else {
            (low, low + MIN_ORTHO_EXTENT)
        }
    }
    let (left, right) = axis(left, right);
    let (bottom, top) = axis(bottom, top);
    (left, right, bottom, top)
}

/// A small, certainly-finite projection of the given kind.
///
/// Used when even sanitized lens parameters overflow an intermediate product
/// (`near` around `1e38` scales `2 * far * near` to infinity): a finite
/// degenerate-view projection is better than a NaN matrix that also breaks
/// `screen_to_world`.
fn conservative_projection(camera_type: CameraType) -> Mat4 {
    let far = MIN_NEAR * 1.0e4;
    match camera_type {
        CameraType::Perspective => {
            Mat4::perspective(std::f32::consts::FRAC_PI_3, 1.0, MIN_NEAR, far)
        }
        CameraType::Orthographic => Mat4::orthographic(-1.0, 1.0, -1.0, 1.0, MIN_NEAR, far),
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
        // `position` and `rotation` are public and may hold a non-finite (or
        // absurdly scaled) pose. Normalizing the rotation first keeps huge
        // quaternion components from overflowing `rotate_vector`, and the
        // direction fallbacks reject anything non-finite or zero so
        // `Mat4::look_at` never receives a degenerate basis.
        let rotation = self.rotation.normalize();
        let (forward, up) = view_basis(
            rotation.rotate_vector(Vec3::FORWARD),
            rotation.rotate_vector(Vec3::UP),
        );
        let eye = if self.position.x.is_finite()
            && self.position.y.is_finite()
            && self.position.z.is_finite()
        {
            self.position
        } else {
            Vec3::ZERO
        };
        self.view_matrix = Mat4::look_at(eye, eye + forward, up);
    }

    /// Rebuilds the projection from the lens fields.
    ///
    /// The lens fields (`fov_y`, `near`, `far`, `ortho_*`) are public and may
    /// be degenerate: zero or reversed ranges, a zero field of view, empty
    /// orthographic bounds, non-finite values. Every one of those divides by
    /// zero inside `Mat4::perspective`/`Mat4::orthographic`, so the parameters
    /// are sanitized here instead of in the math crate (which must keep
    /// unguarded `perspective` semantics for callers that build matrices by
    /// hand). The stored fields are left untouched: reporting and cascade
    /// fitting read them, and `crate::shadow_map` clamps its own copies.
    fn update_projection_matrix(&mut self) {
        let (near, far) = sanitized_depth_range(self.near, self.far);
        let projection = match self.camera_type {
            CameraType::Perspective => Mat4::perspective(
                sanitized_fov_y(self.fov_y),
                self.viewport.aspect_ratio(),
                near,
                far,
            ),
            CameraType::Orthographic => {
                let (left, right, bottom, top) = sanitized_ortho_box(
                    self.ortho_left,
                    self.ortho_right,
                    self.ortho_bottom,
                    self.ortho_top,
                );
                Mat4::orthographic(left, right, bottom, top, near, far)
            }
        };
        self.projection_matrix = if projection.m.iter().all(|value| value.is_finite()) {
            projection
        } else {
            conservative_projection(self.camera_type)
        };
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }

    /// Unprojects a screen position plus NDC depth back into world space.
    ///
    /// This is the inverse of [`Self::world_to_screen`] (which discards depth):
    /// the view-projection matrix is inverted before the transform. If the
    /// matrix is singular, the viewport is empty or any input/result is
    /// non-finite, a finite fallback (the camera position, or the origin when
    /// the position itself is non-finite) is returned instead of a non-finite
    /// point.
    pub fn screen_to_world(&self, screen_pos: Vec2, depth: f32) -> Vec3 {
        let fallback = self.finite_position();
        if self.viewport.width == 0 || self.viewport.height == 0 {
            return fallback;
        }
        if !screen_pos.x.is_finite() || !screen_pos.y.is_finite() || !depth.is_finite() {
            return fallback;
        }
        let ndc_x = (screen_pos.x / self.viewport.width as f32) * 2.0 - 1.0;
        let ndc_y = 1.0 - (screen_pos.y / self.viewport.height as f32) * 2.0;

        match self.view_projection_matrix.inverse() {
            Some(inv_vp) => {
                let world = inv_vp.transform_point(Vec3::new(ndc_x, ndc_y, depth));
                if world.x.is_finite() && world.y.is_finite() && world.z.is_finite() {
                    world
                } else {
                    fallback
                }
            }
            None => fallback,
        }
    }

    /// The camera position, or the origin when it is non-finite.
    fn finite_position(&self) -> Vec3 {
        if self.position.x.is_finite()
            && self.position.y.is_finite()
            && self.position.z.is_finite()
        {
            self.position
        } else {
            Vec3::ZERO
        }
    }

    /// Projects a world position to screen coordinates.
    ///
    /// A point on or behind the camera plane has `w <= 0`; dividing by it would
    /// produce non-finite or mirrored coordinates, so it maps to the viewport
    /// origin. A representation overflow (finite inputs whose NDC or pixel
    /// product is not representable) also maps to the origin instead of
    /// escaping as infinity.
    pub fn world_to_screen(&self, world_pos: Vec3) -> Vec2 {
        let clip = self.view_projection_matrix
            * Vec4::new(world_pos.x, world_pos.y, world_pos.z, 1.0);
        // Negative `w` is behind the camera: the division would still be
        // finite, but it mirrors the point onto the screen. Only the
        // half-space in front (w > 0) has a screen position.
        if !clip.w.is_finite() || clip.w <= f32::EPSILON {
            return Vec2::ZERO;
        }
        let ndc = clip.xyz() / clip.w;
        let screen_x = (ndc.x + 1.0) * 0.5 * self.viewport.width as f32;
        let screen_y = (1.0 - ndc.y) * 0.5 * self.viewport.height as f32;
        if screen_x.is_finite() && screen_y.is_finite() {
            Vec2::new(screen_x, screen_y)
        } else {
            Vec2::ZERO
        }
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
        // Points in front of the camera. With an identity rotation the camera
        // looks along +Z from its position (the view matrix maps +Z to -Z).
        for world in [
            Vec3::new(3.0, 4.0, 8.0),
            Vec3::new(1.5, 6.0, 10.0),
            Vec3::new(4.5, 3.5, 9.5),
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

    #[test]
    fn test_zero_width_viewport_keeps_projection_finite() {
        for viewport in [
            Viewport::new(0, 0, 0, 1080),
            Viewport::new(0, 0, 0, 0),
            Viewport::new(0, 0, 1920, 0),
        ] {
            assert_eq!(viewport.aspect_ratio(), 1.0, "{viewport:?}");
            assert!(viewport.aspect_ratio().is_finite(), "{viewport:?}");

            let mut camera = test_camera();
            camera.set_viewport(viewport);
            camera.update();
            for value in camera.projection_matrix.m {
                assert!(value.is_finite(), "{viewport:?} projection: {value}");
            }
            for value in camera.view_projection_matrix.m {
                assert!(value.is_finite(), "{viewport:?} view-projection: {value}");
            }
            let screen = camera.world_to_screen(Vec3::ZERO);
            assert!(
                screen.x.is_finite() && screen.y.is_finite(),
                "{viewport:?} screen: {screen:?}"
            );
        }
    }

    #[test]
    fn test_non_finite_pose_keeps_matrices_finite_and_invertible() {
        let poses = [
            (Vec3::new(f32::NAN, 0.0, 0.0), ow_math::Quat::IDENTITY),
            (Vec3::new(f32::INFINITY, 1.0, 2.0), ow_math::Quat::IDENTITY),
            (
                Vec3::new(1.0, 2.0, 3.0),
                ow_math::Quat::new(f32::NAN, 0.0, 0.0, 1.0),
            ),
            (
                Vec3::new(1.0, 2.0, 3.0),
                ow_math::Quat::new(1.0e30, 1.0e30, 1.0e30, 1.0e30),
            ),
            (
                Vec3::new(1.0, 2.0, 3.0),
                ow_math::Quat::new(0.0, 0.0, 0.0, 0.0),
            ),
        ];
        for (position, rotation) in poses {
            let mut camera = test_camera();
            camera.position = position;
            camera.rotation = rotation;
            camera.update();
            for value in camera.view_matrix.m {
                assert!(
                    value.is_finite(),
                    "view matrix {value} for {position:?} {rotation:?}"
                );
            }
            for value in camera.view_projection_matrix.m {
                assert!(
                    value.is_finite(),
                    "view-projection {value} for {position:?} {rotation:?}"
                );
            }
            assert!(
                camera.view_matrix.inverse().is_some(),
                "degenerate view for {position:?} {rotation:?}"
            );
        }
    }

    #[test]
    fn test_degenerate_lens_parameters_keep_projection_finite_and_invertible() {
        // (fov_y, near, far): zero and non-finite fields of view, a collapsed
        // range (`near == far`, and `0/0` with both at zero), a reversed range,
        // and a pair big enough to overflow an intermediate product.
        let lenses = [
            (0.0f32, 0.1f32, 200.0f32),
            (f32::NAN, 0.1, 200.0),
            (std::f32::consts::PI, 0.1, 200.0),
            (60f32.to_radians(), 1.0, 1.0),
            (60f32.to_radians(), 0.0, 0.0),
            // Zero near with a positive far: without the `MIN_NEAR` floor the
            // projection collapses to two identical rows and is singular, while
            // still finite, so only the invertibility assertion sees it.
            (60f32.to_radians(), 0.0, 200.0),
            (60f32.to_radians(), 50.0, 5.0),
            (60f32.to_radians(), f32::NAN, f32::INFINITY),
            (60f32.to_radians(), 1.0e38, 3.0e38),
        ];
        for (fov_y, near, far) in lenses {
            let mut camera = test_camera();
            camera.fov_y = fov_y;
            camera.near = near;
            camera.far = far;
            camera.update();
            for value in camera.projection_matrix.m {
                assert!(
                    value.is_finite(),
                    "projection {value} for lens {fov_y} {near} {far}"
                );
            }
            for value in camera.view_projection_matrix.m {
                assert!(
                    value.is_finite(),
                    "view-projection {value} for lens {fov_y} {near} {far}"
                );
            }
            assert!(
                camera.projection_matrix.inverse().is_some(),
                "projection must stay invertible for lens {fov_y} {near} {far}"
            );
            let world = camera.screen_to_world(Vec2::new(640.0, 360.0), 0.5);
            assert!(
                world.x.is_finite() && world.y.is_finite() && world.z.is_finite(),
                "unprojection drifted non-finite for lens {fov_y} {near} {far}: {world:?}"
            );
        }
    }

    #[test]
    fn test_degenerate_orthographic_box_keeps_projection_finite() {
        let boxes = [
            (0.0f32, 0.0f32, 0.0f32, 0.0f32),
            (f32::NAN, 1.0, f32::INFINITY, -1.0),
            (10.0, 0.0, 5.0, -5.0),
            (-1.0e30, 1.0e30, -1.0e30, 1.0e30),
        ];
        for (left, right, bottom, top) in boxes {
            let mut camera =
                Camera::new_orthographic(Vec3::new(0.0, 5.0, 12.0), left, right, bottom, top, 0.1, 200.0);
            // A collapsed depth range divides by zero in the same way.
            camera.near = 2.0;
            camera.far = 2.0;
            camera.update();
            for value in camera.projection_matrix.m {
                assert!(
                    value.is_finite(),
                    "ortho projection {value} for box {left} {right} {bottom} {top}"
                );
            }
            for value in camera.view_projection_matrix.m {
                assert!(
                    value.is_finite(),
                    "ortho view-projection {value} for box {left} {right} {bottom} {top}"
                );
            }
            assert!(
                camera.projection_matrix.inverse().is_some(),
                "ortho projection must stay invertible for box {left} {right} {bottom} {top}"
            );
        }
    }

    #[test]
    fn test_view_basis_keeps_forward_and_up_independent() {
        for (forward, up) in [
            (Vec3::UP, Vec3::UP),
            (Vec3::DOWN, Vec3::UP),
            (Vec3::FORWARD, Vec3::FORWARD),
            (Vec3::ZERO, Vec3::ZERO),
            (
                Vec3::new(f32::NAN, 0.0, 0.0),
                Vec3::new(0.0, f32::INFINITY, 0.0),
            ),
        ] {
            let (forward, up) = view_basis(forward, up);
            for direction in [forward, up] {
                assert!(
                    direction.x.is_finite()
                        && direction.y.is_finite()
                        && direction.z.is_finite(),
                    "non-finite direction {direction:?}"
                );
                assert!(
                    (direction.length() - 1.0).abs() < 1.0e-3,
                    "direction not unit: {direction:?}"
                );
            }
            assert!(
                up.cross(forward).length() > 1.0e-3,
                "forward and up are parallel: {forward:?} {up:?}"
            );
        }
    }

    #[test]
    fn test_world_to_screen_rejects_unrepresentable_screen_coordinates() {
        // Orthographic: clip.w is 1, so an overflowing world coordinate is not
        // caught by the `w` guard and used to produce an infinite screen point.
        let mut camera =
            Camera::new_orthographic(Vec3::ZERO, -1.0, 1.0, -1.0, 1.0, 0.1, 100.0);
        camera.update();
        let screen = camera.world_to_screen(Vec3::new(f32::MAX, 0.0, 0.0));
        assert!(screen.x.is_finite() && screen.y.is_finite());
        assert_eq!(screen, Vec2::ZERO);

        // Non-finite world positions never escape as non-finite screen points.
        for world in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
        ] {
            let screen = camera.world_to_screen(world);
            assert!(
                screen.x.is_finite() && screen.y.is_finite(),
                "{world:?} -> {screen:?}"
            );
        }
    }

    #[test]
    fn test_world_to_screen_rejects_points_behind_the_camera() {
        // The sentinel is only meaningful if the mirrored projection of a
        // behind-camera point cannot reach it: for a perspective camera those
        // points have `clip.w < 0`, and dividing by it used to mirror them onto
        // a plausible-looking on-screen position.
        let camera = test_camera();
        let forward = camera.rotation.rotate_vector(Vec3::FORWARD);
        let front = camera.position + forward * 10.0;
        let behind = camera.position - forward * 10.0;
        let clip = |world: Vec3| {
            camera.view_projection_matrix * Vec4::new(world.x, world.y, world.z, 1.0)
        };
        assert!(clip(front).w > 0.0, "front point must have a positive w");
        assert!(clip(behind).w < 0.0, "behind point must have a negative w");

        assert_ne!(camera.world_to_screen(front), Vec2::ZERO);
        assert_eq!(
            camera.world_to_screen(behind),
            Vec2::ZERO,
            "a behind-camera point must map to the sentinel, not mirror on screen"
        );
    }

    #[test]
    fn test_screen_to_world_rejects_non_finite_inputs() {
        let camera = test_camera();
        for (screen, depth) in [
            (Vec2::new(f32::NAN, 20.0), 0.5),
            (Vec2::new(10.0, f32::INFINITY), 0.5),
            (Vec2::new(10.0, 20.0), f32::NAN),
            (Vec2::new(10.0, 20.0), f32::INFINITY),
        ] {
            let world = camera.screen_to_world(screen, depth);
            assert!(
                world.x.is_finite() && world.y.is_finite() && world.z.is_finite(),
                "{screen:?} at depth {depth} -> {world:?}"
            );
            assert_eq!(world, camera.position, "{screen:?} at depth {depth}");
        }

        // The fallback itself must stay finite even when the pose does not.
        let mut camera = test_camera();
        camera.position = Vec3::new(f32::NAN, 0.0, 0.0);
        camera.view_projection_matrix = Mat4 { m: [0.0; 16] };
        let world = camera.screen_to_world(Vec2::new(10.0, 20.0), 0.5);
        assert!(world.x.is_finite() && world.y.is_finite() && world.z.is_finite());
    }
}
