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
/// collapsed axis (the default of a not-yet-configured camera) would give an
/// infinite scale, and an axis spanning opposite `f32::MAX` ends overflows the
/// extent itself to infinity, giving a zero scale instead - both unusable.
fn sanitized_ortho_box(left: f32, right: f32, bottom: f32, top: f32) -> (f32, f32, f32, f32) {
    fn axis(min: f32, max: f32) -> (f32, f32) {
        let min = if min.is_finite() { min } else { -1.0 };
        let max = if max.is_finite() { max } else { 1.0 };
        let (mut low, mut high) = if max >= min { (min, max) } else { (max, min) };
        // Ends are individually finite but their difference may not be. Pull
        // the box in around its exact f64 centre so the span stays finite.
        if !(high - low).is_finite() {
            let center = (low as f64 + high as f64) * 0.5;
            let half = f32::MAX as f64 * 0.25;
            low = (center - half) as f32;
            high = (center + half) as f32;
        }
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

/// Builds a view matrix for `eye` looking along `forward` with `up`.
///
/// `Mat4::look_at(eye, eye + forward, up)` loses the direction when `eye` is so
/// large that `forward` vanishes in the sum (an f32 ulp at 1e30 is 1e23, so the
/// target rounds back onto the eye and the camera silently looks along
/// `Vec3::FORWARD`). The basis is therefore built at the origin, where the
/// direction survives, and only the translation is applied here - saturated
/// exactly like `look_at` does.
fn view_matrix(eye: Vec3, forward: Vec3, up: Vec3) -> Mat4 {
    let mut view = Mat4::look_at(Vec3::ZERO, forward, up);
    let rows = [
        (Vec3::new(view.m[0], view.m[4], view.m[8]), true),
        (Vec3::new(view.m[1], view.m[5], view.m[9]), true),
        (Vec3::new(-view.m[2], -view.m[6], -view.m[10]), false),
    ];
    for (index, (direction, negate)) in rows.into_iter().enumerate() {
        let mut value = direction.dot(&eye);
        if !value.is_finite() {
            let exact = direction.x as f64 * eye.x as f64
                + direction.y as f64 * eye.y as f64
                + direction.z as f64 * eye.z as f64;
            if exact.is_finite() {
                value = exact.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32;
            }
        }
        view.m[12 + index] = if negate { -value } else { value };
    }
    view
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
        self.view_matrix = view_matrix(eye, forward, up);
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
            // Opposite f32::MAX ends: the extent itself overflows, so the
            // naive span check kept it and `Mat4::orthographic` got a zero
            // scale (finite but singular).
            (-f32::MAX, f32::MAX, -f32::MAX, f32::MAX),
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

    // ------------------------------------------------------------------
    // Hostile sweep
    // ------------------------------------------------------------------

    /// Deterministic xorshift32 used by the hostile sweeps. The identical
    /// generator and seed are repeated in `ow-world::camera`'s sweep so both
    /// crates are probed with the same raw input stream.
    struct XorShift32(u32);

    impl XorShift32 {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        /// Uniform in `[0, 1)`.
        fn unit(&mut self) -> f32 {
            (self.next_u32() >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn pick(&mut self, values: &[f32]) -> f32 {
            values[(self.next_u32() as usize) % values.len()]
        }
    }

    /// Values a hostile caller can put in a public `f32` camera field:
    /// zero, subnormal, both signs, huge magnitudes, both infinities and NaN.
    const HOSTILE_F32: &[f32] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::EPSILON,
        1.0e-30,
        -1.0e-30,
        1.0e30,
        -1.0e30,
        1.0e38,
        -1.0e38,
        f32::MAX,
        -f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];

    fn hostile_f32(rng: &mut XorShift32) -> f32 {
        match rng.next_u32() % 3 {
            0 => rng.pick(HOSTILE_F32),
            1 => {
                // Log-uniform magnitude across the whole 1e-30..1e30 range.
                let magnitude = 10.0f32.powf(rng.range(-30.0, 30.0));
                if (rng.next_u32() & 1) == 0 {
                    magnitude
                } else {
                    -magnitude
                }
            }
            _ => rng.range(-4.0, 4.0),
        }
    }

    fn hostile_vec3(rng: &mut XorShift32) -> Vec3 {
        Vec3::new(hostile_f32(rng), hostile_f32(rng), hostile_f32(rng))
    }

    fn hostile_quat(rng: &mut XorShift32) -> ow_math::Quat {
        match rng.next_u32() % 4 {
            0 => ow_math::Quat::IDENTITY,
            1 => ow_math::Quat::from_euler(
                hostile_f32(rng),
                hostile_f32(rng),
                hostile_f32(rng),
            ),
            2 => ow_math::Quat::new(
                hostile_f32(rng),
                hostile_f32(rng),
                hostile_f32(rng),
                hostile_f32(rng),
            ),
            _ => {
                // Pole poses: looking straight up or down.
                let pitch = if (rng.next_u32() & 1) == 0 {
                    std::f32::consts::FRAC_PI_2
                } else {
                    -std::f32::consts::FRAC_PI_2
                };
                ow_math::Quat::from_euler(0.0, pitch, rng.range(-7.0, 7.0))
            }
        }
    }

    fn hostile_viewport(rng: &mut XorShift32) -> Viewport {
        // `u32` cannot be negative; zero, tiny, ordinary and huge cover the
        // hostile ends of the public viewport type.
        const SIDES: &[u32] = &[0, 1, 2, 3, 640, 720, 1920, u32::MAX / 2, u32::MAX];
        let mut side = || SIDES[(rng.next_u32() as usize) % SIDES.len()];
        Viewport::new(0, 0, side(), side())
    }

    /// `(fov_y, near, far)` with every degenerate combination the public lens
    /// fields allow: outside 1..179 degrees, zero, NaN, equal, reversed,
    /// subnormal and overflow-prone pairs.
    fn hostile_lens(rng: &mut XorShift32) -> (f32, f32, f32) {
        let fov = match rng.next_u32() % 4 {
            0 => rng.range(1.0f32.to_radians(), 179.0f32.to_radians()),
            1 => rng.pick(&[
                0.0,
                std::f32::consts::PI,
                -1.0,
                180.0f32.to_radians(),
                1.0e30,
            ]),
            2 => rng.range(-3.2, 6.4),
            _ => rng.pick(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
        };
        let near = match rng.next_u32() % 6 {
            0 => 0.0,
            1 => rng.range(-10.0, 10.0),
            2 => rng.pick(&[
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
            ]),
            3 => 10.0f32.powf(rng.range(-30.0, 38.0)),
            4 => rng.range(0.0, 1.0e4),
            _ => 1.0e-4,
        };
        let far = match rng.next_u32() % 5 {
            0 => near,       // collapsed range
            1 => near * 0.5, // reversed range
            2 => rng.pick(&[
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
            ]),
            3 => 10.0f32.powf(rng.range(-30.0, 38.0)),
            _ => rng.range(0.0, 1.0e6),
        };
        (fov, near, far)
    }

    fn hostile_camera(rng: &mut XorShift32) -> Camera {
        let position = hostile_vec3(rng);
        let rotation = hostile_quat(rng);
        let (fov, near, far) = hostile_lens(rng);
        let viewport = hostile_viewport(rng);
        let mut camera = if (rng.next_u32() & 1) == 0 {
            Camera::new_perspective(position, fov, near, far)
        } else {
            Camera::new_orthographic(
                position,
                hostile_f32(rng),
                hostile_f32(rng),
                hostile_f32(rng),
                hostile_f32(rng),
                near,
                far,
            )
        };
        camera.rotation = rotation;
        camera.viewport = viewport;
        camera.update();
        camera
    }

    fn finite_vec(v: Vec3) -> bool {
        v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
    }

    #[test]
    fn hostile_sweep_keeps_camera_matrices_finite() {
        let mut rng = XorShift32::new(0xC0FF_EE22);
        let mut perspective = 0u32;
        let mut orthographic = 0u32;
        let mut conservative = 0u32;
        for case in 0..512 {
            let camera = hostile_camera(&mut rng);
            match camera.camera_type {
                CameraType::Perspective => perspective += 1,
                CameraType::Orthographic => orthographic += 1,
            }
            if camera.projection_matrix.m == conservative_projection(camera.camera_type).m {
                // The lens overflowed an intermediate product: the sweep must
                // reach the fallback, not just the ordinary sanitized path.
                conservative += 1;
            }
            for (name, matrix) in [
                ("view", camera.view_matrix),
                ("projection", camera.projection_matrix),
            ] {
                assert!(
                    matrix.m.iter().all(|v| v.is_finite()),
                    "case {case}: {name} has a non-finite entry: {:?}",
                    matrix.m
                );
            }
            assert!(
                camera.view_matrix.inverse().is_some(),
                "case {case}: view must stay invertible"
            );
            assert!(
                camera.projection_matrix.inverse().is_some(),
                "case {case}: projection must stay invertible"
            );
            // The product can overflow f32 when a huge eye meets a huge depth
            // term; `inverse` refuses a non-finite product and both consumers
            // then return their documented sentinels (pinned in the consumer
            // sweep). Even a finite product can be too ill-conditioned to
            // certify, so only the refusal direction is a hard contract.
            if !camera
                .view_projection_matrix
                .m
                .iter()
                .all(|v| v.is_finite())
            {
                assert!(
                    camera.view_projection_matrix.inverse().is_none(),
                    "case {case}: non-finite view-projection cannot invert"
                );
            }
        }
        assert!(perspective > 64, "sweep missed perspective cameras: {perspective}");
        assert!(
            orthographic > 64,
            "sweep missed orthographic cameras: {orthographic}"
        );
        assert!(
            conservative > 0,
            "sweep never reached the conservative projection fallback"
        );
    }

    #[test]
    fn hostile_sweep_keeps_consumers_finite_or_on_their_sentinel() {
        let mut rng = XorShift32::new(0xD15E_A5E1);
        for case in 0..512 {
            let camera = hostile_camera(&mut rng);
            let position = camera.position;
            let fallback = if finite_vec(position) {
                position
            } else {
                Vec3::ZERO
            };

            // A hostile world point may be off-screen or unrepresentable, but
            // the screen vector itself never escapes as non-finite.
            let world = hostile_vec3(&mut rng);
            let screen = camera.world_to_screen(world);
            assert!(
                screen.x.is_finite() && screen.y.is_finite(),
                "case {case}: world {world:?} -> screen {screen:?}"
            );

            // Non-finite unprojection inputs map to the documented fallback
            // (the camera position, or the origin when that is non-finite).
            let hostile_screen = Vec2::new(hostile_f32(&mut rng), hostile_f32(&mut rng));
            let hostile_depth = hostile_f32(&mut rng);
            let world = camera.screen_to_world(hostile_screen, hostile_depth);
            assert!(
                finite_vec(world),
                "case {case}: screen {hostile_screen:?} at {hostile_depth} -> {world:?}"
            );
            if !hostile_screen.x.is_finite()
                || !hostile_screen.y.is_finite()
                || !hostile_depth.is_finite()
            {
                assert_eq!(
                    world, fallback,
                    "case {case}: non-finite input must use the documented fallback"
                );
            }

            // The matrix product itself can overflow f32 when a huge eye meets
            // a huge depth term; `world_to_screen`/`screen_to_world` are the
            // documented contract at that edge and stay finite above. A finite
            // product is not always certifiably invertible either (the inverse
            // is best-effort at extreme conditioning), so invertibility is only
            // pinned by the round-trip test below where it is meaningful.
        }
    }

    /// The view matrix must look along the sanitized forward direction even
    /// when the quaternion is hostile. `ow-world::camera`'s sweep pins the same
    /// rule for its look-at basis, so the two crates agree where they overlap.
    #[test]
    fn hostile_sweep_view_looks_along_the_sanitized_forward() {
        let mut rng = XorShift32::new(0x1EAD_BEEF);
        for case in 0..256 {
            let camera = hostile_camera(&mut rng);
            let normalized = camera.rotation.normalize();
            let (forward, _) = view_basis(
                normalized.rotate_vector(Vec3::FORWARD),
                normalized.rotate_vector(Vec3::UP),
            );
            // Column-major: m[2], m[6], m[10] are the z row of the rotation.
            let view_forward = Vec3::new(
                -camera.view_matrix.m[2],
                -camera.view_matrix.m[6],
                -camera.view_matrix.m[10],
            );
            let error = (view_forward - forward).length();
            assert!(
                error < 1.0e-3,
                "case {case}: view forward {view_forward:?} != sanitized {forward:?}"
            );
            assert!(
                (forward.length() - 1.0).abs() < 1.0e-3,
                "case {case}: forward is not unit: {forward:?}"
            );
        }
    }

    /// For every representable view-projection, a point in front round-trips
    /// through `world_to_screen` / `screen_to_world`; points behind map to the
    /// sentinel instead of being mirrored onto the screen.
    #[test]
    fn hostile_sweep_round_trips_in_front_and_rejects_behind() {
        let mut rng = XorShift32::new(0x51CE_5EED);
        let mut checked = 0u32;
        for case in 0..256 {
            // Origin eye keeps every lens representable in the view-projection
            // product; orientation, FOV, near/far and viewport stay hostile.
            let rotation = hostile_quat(&mut rng);
            let (fov, near, far) = hostile_lens(&mut rng);
            let mut camera = Camera::new_perspective(Vec3::ZERO, fov, near, far);
            camera.rotation = rotation;
            camera.viewport = Viewport::new(0, 0, 640, 360);
            camera.update();

            // The projection may have fallen back to the conservative one
            // (huge near times huge far overflows an intermediate product), so
            // read the effective near plane back from the matrix instead of
            // assuming the fields were used verbatim:
            // m[10] = -(f+n)/(f-n), m[14] = -2fn/(f-n) => n = m14/(m10-1).
            let m = camera.projection_matrix.m;
            let near = m[14] / (m[10] - 1.0);
            assert!(near > 0.0 && near.is_finite(), "case {case}: near {near}");
            // NDC z approached as the distance grows without bound.
            let asymptote = -m[10];
            let normalized = rotation.normalize();
            let (forward, _) = view_basis(
                normalized.rotate_vector(Vec3::FORWARD),
                normalized.rotate_vector(Vec3::UP),
            );
            let clip_of = |world: Vec3| {
                camera.view_projection_matrix * Vec4::new(world.x, world.y, world.z, 1.0)
            };

            // Within a hundred near planes of the eye, where f32 depth
            // precision still supports a round trip.
            for factor in [1.5f32, 10.0, 100.0] {
                let distance = (near * factor).min(f32::MAX);
                let front = forward * distance;
                let clip = clip_of(front);
                assert!(
                    clip.w.is_finite() && clip.w > 0.0,
                    "case {case}: a front point must have a positive finite w, got {}",
                    clip.w
                );

                let ndc = Vec2::new(clip.x / clip.w, clip.y / clip.w);
                let expected = Vec2::new(
                    (ndc.x + 1.0) * 0.5 * camera.viewport.width as f32,
                    (1.0 - ndc.y) * 0.5 * camera.viewport.height as f32,
                );
                let screen = camera.world_to_screen(front);
                if expected.x.is_finite() && expected.y.is_finite() {
                    assert_eq!(screen, expected, "case {case}: screen must be the ndc");
                }

                // Behind the eye the perspective divide would mirror the
                // point onto the screen; it must be rejected for every lens.
                let behind = -forward * distance;
                assert_eq!(
                    camera.world_to_screen(behind),
                    Vec2::ZERO,
                    "case {case}: a behind point must map to the sentinel, not mirror"
                );

                let depth = clip.z / clip.w;
                let unprojected = camera.screen_to_world(screen, depth);
                assert!(
                    finite_vec(unprojected),
                    "case {case}: unprojection escaped finite: {unprojected:?}"
                );
                if screen == Vec2::ZERO || !depth.is_finite() {
                    // The f32 product cannot represent this pixel or depth;
                    // the documented sentinel is the only contract left.
                    continue;
                }
                if asymptote - depth <= 1.0e-3 * asymptote.abs().max(1.0) {
                    // Numerically at the plane at infinity: the inverse cannot
                    // recover a distance, so the finite fallback asserted above
                    // is the whole contract for this sample.
                    continue;
                }
                let error = (unprojected - front).length();
                let tolerance = 1.0e-2 * (1.0 + front.length());
                assert!(
                    error <= tolerance,
                    "case {case}: lens {fov} {near} {far}, {front:?} -> {screen:?} at {depth} -> {unprojected:?} (error {error})"
                );
                checked += 1;
            }
        }
        assert!(checked > 256, "sweep degenerated: only {checked} cases");
    }

    /// Orthographic and perspective keep their defining row structure and map
    /// their near/far planes per contract even after hostile lens fields.
    #[test]
    fn hostile_sweep_projection_kind_contracts() {
        let mut rng = XorShift32::new(0x0A7B_0C1D);
        for case in 0..512 {
            let camera = hostile_camera(&mut rng);
            match camera.camera_type {
                CameraType::Perspective => {
                    assert_eq!(camera.projection_matrix.m[11], -1.0, "case {case}");
                    assert_eq!(camera.projection_matrix.m[15], 0.0, "case {case}");
                    assert_eq!(camera.projection_matrix.m[3], 0.0, "case {case}");
                    assert_eq!(camera.projection_matrix.m[7], 0.0, "case {case}");
                }
                CameraType::Orthographic => {
                    assert_eq!(camera.projection_matrix.m[3], 0.0, "case {case}");
                    assert_eq!(camera.projection_matrix.m[7], 0.0, "case {case}");
                    assert_eq!(camera.projection_matrix.m[11], 0.0, "case {case}");
                    assert_eq!(camera.projection_matrix.m[15], 1.0, "case {case}");
                }
            }
        }

        // Near and far planes on a sane camera, along its actual forward.
        let mut camera = test_camera();
        camera.rotation = ow_math::Quat::IDENTITY;
        camera.update();
        let forward = Vec3::FORWARD;
        let ndc_z = |camera: &Camera, world: Vec3| {
            let clip = camera.view_projection_matrix * Vec4::new(world.x, world.y, world.z, 1.0);
            clip.z / clip.w
        };
        let near = ndc_z(&camera, camera.position + forward * camera.near);
        let far = ndc_z(&camera, camera.position + forward * camera.far);
        assert!((near + 1.0).abs() < 1.0e-3, "near -> {near}");
        assert!((far - 1.0).abs() < 1.0e-2, "far -> {far}");

        // Orthographic: the box maps onto the clip cube and w stays 1, so a
        // behind point is *not* rejected (there is no perspective divide).
        let mut camera =
            Camera::new_orthographic(Vec3::ZERO, -2.0, 6.0, -3.0, 5.0, 1.0, 11.0);
        camera.update();
        // The view looks along +Z, so the near plane sits at world z = +1.
        for (world, expected) in [
            (Vec3::new(-2.0, -3.0, 1.0), Vec3::new(-1.0, -1.0, -1.0)),
            (Vec3::new(6.0, 5.0, 11.0), Vec3::new(1.0, 1.0, 1.0)),
        ] {
            let clip = camera.view_projection_matrix * Vec4::new(world.x, world.y, world.z, 1.0);
            assert_eq!(clip.w, 1.0);
            let ndc = clip.xyz();
            assert!(
                (ndc - expected).length() < 1.0e-4,
                "{world:?} -> {ndc:?}, expected {expected:?}"
            );
        }
        // Behind the orthographic camera (view space z is positive), where a
        // perspective matrix would have a negative w: still a finite point.
        let behind = Vec3::new(0.0, 0.0, -5.0);
        assert!(finite_vec(behind));
        let screen = camera.world_to_screen(behind);
        assert!(
            screen.x.is_finite() && screen.y.is_finite(),
            "ortho has no behind sentinel: {screen:?}"
        );
    }
}
