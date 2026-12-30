//! Năm lò xo chuẩn mục 4.5, quy đổi `Period = T / (2π)` cho `Windows.UI.Composition`,
//! và theo dõi vận tốc giải tích để giữ đà khi đổi hướng giữa chừng.

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::Foundation::Numerics::{Vector2, Vector3};
use windows::Foundation::{IReference, TimeSpan};
use windows::UI::Composition::{
    Compositor, SpringScalarNaturalMotionAnimation, SpringVector2NaturalMotionAnimation,
    SpringVector3NaturalMotionAnimation,
};

thread_local! {
    /// Cấu hình chuyển động hiện tại trên luồng giao diện: `(êm, hệ số chu kỳ)`.
    static TUNE: Cell<(bool, f32)> = const { Cell::new((false, 1.0)) };
}

/// Đặt kiểu chuyển động (`smooth = true` là độ tắt 1,0 không nảy quá đích) và hệ số chu kỳ.
pub fn set_tune(smooth: bool, period_scale: f32) {
    let scale = if period_scale.is_finite() && period_scale > 0.0 {
        period_scale
    } else {
        1.0
    };
    TUNE.with(|t| t.set((smooth, scale)));
}

pub fn tune() -> (bool, f32) {
    TUNE.with(Cell::get)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spring {
    Press,
    Slide,
    Follow,
    Open,
    Close,
}

impl Spring {
    pub const fn base_params(self) -> (f32, f32) {
        match self {
            Self::Press => (0.24, 0.86),
            Self::Slide => (0.34, 0.74),
            Self::Follow => (0.50, 0.84),
            Self::Open => (0.50, 0.76),
            Self::Close => (0.34, 1.0),
        }
    }

    pub const fn base_max_settle_ms(self) -> u64 {
        match self {
            Self::Press => 360,
            Self::Slide => 560,
            Self::Follow => 760,
            Self::Open => 820,
            Self::Close => 620,
        }
    }

    fn params_with(self, (smooth, scale): (bool, f32)) -> (f32, f32) {
        let (period, damping) = self.base_params();
        (period * scale, if smooth { 1.0 } else { damping })
    }

    fn max_settle_ms_with(self, (_, scale): (bool, f32)) -> u64 {
        (self.base_max_settle_ms() as f32 * scale).ceil() as u64
    }

    pub fn params(self) -> (f32, f32) {
        self.params_with(tune())
    }

    /// Quy đổi chu kỳ `T` (theo `motion.js`: `omega = 2*pi/T`) sang `Period` của
    /// `Windows.UI.Composition` (`Period = T / (2*pi)`).
    pub fn composition_period(self) -> TimeSpan {
        let (period_secs, _) = self.params();
        let tau_secs = f64::from(period_secs) / std::f64::consts::TAU;
        TimeSpan {
            duration: (tau_secs * 10_000_000.0).round() as i64,
        }
    }

    pub fn scalar(
        self,
        compositor: &Compositor,
        final_value: f32,
        initial_velocity: Option<f32>,
    ) -> windows::core::Result<SpringScalarNaturalMotionAnimation> {
        let (_, damping) = self.params();
        let anim = compositor.CreateSpringScalarAnimation()?;
        anim.SetPeriod(self.composition_period())?;
        anim.SetDampingRatio(damping)?;
        let target: IReference<f32> = final_value.into();
        anim.SetFinalValue(&target)?;
        if let Some(v) = initial_velocity {
            anim.SetInitialVelocity(v)?;
        }
        Ok(anim)
    }

    pub fn vector2(
        self,
        compositor: &Compositor,
        final_value: Vector2,
        initial_velocity: Option<Vector2>,
    ) -> windows::core::Result<SpringVector2NaturalMotionAnimation> {
        let (_, damping) = self.params();
        let anim = compositor.CreateSpringVector2Animation()?;
        anim.SetPeriod(self.composition_period())?;
        anim.SetDampingRatio(damping)?;
        let target: IReference<Vector2> = final_value.into();
        anim.SetFinalValue(&target)?;
        if let Some(v) = initial_velocity {
            anim.SetInitialVelocity(v)?;
        }
        Ok(anim)
    }

    pub fn vector3(
        self,
        compositor: &Compositor,
        final_value: Vector3,
        initial_velocity: Option<Vector3>,
    ) -> windows::core::Result<SpringVector3NaturalMotionAnimation> {
        let (_, damping) = self.params();
        let anim = compositor.CreateSpringVector3Animation()?;
        anim.SetPeriod(self.composition_period())?;
        anim.SetDampingRatio(damping)?;
        let target: IReference<Vector3> = final_value.into();
        anim.SetFinalValue(&target)?;
        if let Some(v) = initial_velocity {
            anim.SetInitialVelocity(v)?;
        }
        Ok(anim)
    }

    /// Đánh giá nghiệm giải tích `(x(t), v(t))` của lò xo tuyến tính có vận tốc đầu `v0`.
    pub fn sample(self, x0: f32, v0: f32, target: f32, dt_secs: f32) -> (f32, f32) {
        self.sample_with(tune(), x0, v0, target, dt_secs)
    }

    fn sample_with(
        self,
        t_cfg: (bool, f32),
        x0: f32,
        v0: f32,
        target: f32,
        dt_secs: f32,
    ) -> (f32, f32) {
        if dt_secs <= 0.0 {
            return (x0, v0);
        }
        let (period, zeta) = self.params_with(t_cfg);
        let omega = std::f32::consts::TAU / period;
        let y0 = x0 - target;
        let t = dt_secs;

        if zeta >= 1.0 - 1e-4 {
            // Tắt dần tới hạn: y(t) = (A + B*t) * e^(-w*t)
            let a = y0;
            let b = v0 + omega * y0;
            let e = (-omega * t).exp();
            let y = (a + b * t) * e;
            let v = (b - omega * (a + b * t)) * e;
            (target + y, v)
        } else {
            // Tắt dần dưới tới hạn
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let a = y0;
            let b = (v0 + zeta * omega * y0) / wd;
            let e = (-zeta * omega * t).exp();
            let (s, c) = (wd * t).sin_cos();
            let y = e * (a * c + b * s);
            let v = e * ((-zeta * omega * a + wd * b) * c + (-zeta * omega * b - wd * a) * s);
            (target + y, v)
        }
    }

    /// Thời gian lắng tối đa xấp xỉ để đặt bộ hẹn thu cửa sổ và dọn mặt vẽ.
    pub fn max_settle_ms(self) -> u64 {
        self.max_settle_ms_with(tune())
    }
}

/// Theo dõi một đại lượng lò xo 1D để lấy mẫu vận tốc khi đổi hướng giữa chừng.
#[derive(Clone, Copy, Debug)]
pub struct TrackedSpring {
    pub x0: f32,
    pub v0: f32,
    pub target: f32,
    pub spring: Spring,
    tune: (bool, f32),
    pub started: Instant,
    settled_flag: bool,
}

impl TrackedSpring {
    pub fn settled(val: f32) -> Self {
        Self {
            x0: val,
            v0: 0.0,
            target: val,
            spring: Spring::Slide,
            tune: (false, 1.0),
            started: Instant::now() - Duration::from_secs(10),
            settled_flag: true,
        }
    }

    pub fn snap(&mut self, val: f32) {
        self.x0 = val;
        self.v0 = 0.0;
        self.target = val;
        self.settled_flag = true;
    }

    pub fn current(&self, now: Instant) -> (f32, f32) {
        if self.settled_flag {
            return (self.target, 0.0);
        }
        let dt = now.saturating_duration_since(self.started).as_secs_f32();
        self.spring.sample_with(self.tune, self.x0, self.v0, self.target, dt)
    }

    pub fn retarget(&mut self, spring: Spring, new_target: f32, now: Instant) -> f32 {
        let (cur_x, cur_v) = self.current(now);
        self.x0 = cur_x;
        self.v0 = cur_v;
        self.target = new_target;
        self.spring = spring;
        self.tune = tune();
        self.started = now;
        self.settled_flag = (cur_x - new_target).abs() < 1e-3 && cur_v.abs() < 1e-2;
        cur_v
    }

    /// Hích một cái rồi để lò xo kéo về đích cũ. Trả vận tốc lúc bắt đầu.
    pub fn kick(&mut self, spring: Spring, speed: f32, now: Instant) -> f32 {
        self.retarget(spring, self.target, now);
        self.v0 += speed;
        self.settled_flag = false;
        self.v0
    }

    pub fn is_settled(&self, now: Instant, pos_eps: f32, vel_eps: f32) -> bool {
        if self.settled_flag {
            return true;
        }
        let dt = now.saturating_duration_since(self.started).as_secs_f32();
        let cap = (self.spring.max_settle_ms_with(self.tune) as f32 / 1000.0 + 1.0).max(2.0);
        if dt >= cap {
            return true;
        }
        let (x, v) = self.spring.sample_with(self.tune, self.x0, self.v0, self.target, dt);
        (x - self.target).abs() <= pos_eps && v.abs() <= vel_eps
    }

    pub fn settle_deadline(&self) -> Option<Instant> {
        if self.settled_flag {
            None
        } else {
            Some(self.started + Duration::from_millis(self.spring.max_settle_ms_with(self.tune)))
        }
    }
}

/// Theo dõi một đại lượng lò xo 2D (`Offset`, `Size`, `CornerRadius`).
#[derive(Clone, Copy, Debug)]
pub struct TrackedSpring2 {
    pub x0: Vector2,
    pub v0: Vector2,
    pub target: Vector2,
    pub spring: Spring,
    tune: (bool, f32),
    pub started: Instant,
    settled_flag: bool,
}

impl TrackedSpring2 {
    pub fn settled(val: Vector2) -> Self {
        Self {
            x0: val,
            v0: Vector2::zero(),
            target: val,
            spring: Spring::Open,
            tune: (false, 1.0),
            started: Instant::now() - Duration::from_secs(10),
            settled_flag: true,
        }
    }

    pub fn snap(&mut self, val: Vector2) {
        self.x0 = val;
        self.v0 = Vector2::zero();
        self.target = val;
        self.settled_flag = true;
    }

    pub fn current(&self, now: Instant) -> (Vector2, Vector2) {
        if self.settled_flag {
            return (self.target, Vector2::zero());
        }
        let dt = now.saturating_duration_since(self.started).as_secs_f32();
        let (x, vx) = self.spring.sample_with(self.tune, self.x0.x, self.v0.x, self.target.x, dt);
        let (y, vy) = self.spring.sample_with(self.tune, self.x0.y, self.v0.y, self.target.y, dt);
        (Vector2 { x, y }, Vector2 { x: vx, y: vy })
    }

    pub fn retarget(&mut self, spring: Spring, new_target: Vector2, now: Instant) -> Vector2 {
        let (cur_x, cur_v) = self.current(now);
        self.x0 = cur_x;
        self.v0 = cur_v;
        self.target = new_target;
        self.spring = spring;
        self.tune = tune();
        self.started = now;
        self.settled_flag = (cur_x.x - new_target.x).abs() < 1e-3
            && (cur_x.y - new_target.y).abs() < 1e-3
            && cur_v.x.abs() < 1e-2
            && cur_v.y.abs() < 1e-2;
        cur_v
    }

    /// Như [`TrackedSpring::kick`], theo chiều dọc.
    pub fn kick_y(&mut self, spring: Spring, speed: f32, now: Instant) -> f32 {
        self.retarget(spring, self.target, now);
        self.v0.y += speed;
        self.settled_flag = false;
        self.v0.y
    }

    pub fn is_settled(&self, now: Instant) -> bool {
        if self.settled_flag {
            return true;
        }
        let dt = now.saturating_duration_since(self.started).as_secs_f32();
        let cap = (self.spring.max_settle_ms_with(self.tune) as f32 / 1000.0 + 1.0).max(2.0);
        if dt >= cap {
            return true;
        }
        let (p, v) = self.current(now);
        (p.x - self.target.x).abs() <= 0.25
            && (p.y - self.target.y).abs() <= 0.25
            && v.x.abs() <= 2.0
            && v.y.abs() <= 2.0
    }

    pub fn settle_deadline(&self) -> Option<Instant> {
        if self.settled_flag {
            None
        } else {
            Some(self.started + Duration::from_millis(self.spring.max_settle_ms_with(self.tune)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::Ui;

    #[test]
    fn springs_match_mockup() {
        assert_eq!(Spring::Press.params(), (0.24, 0.86));
        assert_eq!(Spring::Slide.params(), (0.34, 0.74));
        assert_eq!(Spring::Follow.params(), (0.50, 0.84));
        assert_eq!(Spring::Open.params(), (0.50, 0.76));
        assert_eq!(Spring::Close.params(), (0.34, 1.0));
    }

    #[test]
    fn composition_spring_builders_set_period_and_damping() {
        let ui = Ui::new().expect("Ui::new() phải thành công");
        let comp = ui.compositor();
        let s = Spring::Open
            .scalar(comp, 755.0, None)
            .expect("Spring::Open.scalar phải thành công");
        // 0.50 / (2*pi) = 0.079577 s -> 795_775 ticks (100 ns)
        assert!((s.Period().unwrap().duration - 795_775).abs() <= 2);
        assert!((s.DampingRatio().unwrap() - 0.76).abs() < 1e-5);

        let v = Spring::Close
            .vector2(
                comp,
                Vector2 { x: 288.0, y: 34.0 },
                Some(Vector2 { x: 10.0, y: -20.0 }),
            )
            .expect("Spring::Close.vector2 phải thành công");
        // 0.34 / (2*pi) = 0.054113 s -> 541_127 ticks (100 ns)
        assert!((v.Period().unwrap().duration - 541_127).abs() <= 2);
        assert!((v.DampingRatio().unwrap() - 1.0).abs() < 1e-5);
        assert_eq!(v.InitialVelocity().unwrap(), Vector2 { x: 10.0, y: -20.0 });
    }

    #[test]
    fn analytical_spring_converges_and_keeps_initial_velocity() {
        let (x1, v1) = Spring::Open.sample(34.0, 0.0, 755.0, 0.10);
        assert!(x1 > 34.0 && v1 > 100.0);
        // Đảo chiều giữ nguyên vận tốc đầu v1 > 0: vị trí ban đầu tiếp tục trôi theo đà trước khi quay lại.
        let (x2, v2) = Spring::Close.sample(x1, v1, 34.0, 0.008);
        assert!(x2 > x1 && v2 > 0.0, "x1={x1}, x2={x2}, v1={v1}, v2={v2}");
        let (xf, vf) = Spring::Close.sample(x1, v1, 34.0, 1.5);
        assert!((xf - 34.0).abs() < 0.1 && vf.abs() < 0.5);
    }

    #[test]
    fn tracked_spring2_retarget_preserves_momentum() {
        let t0 = Instant::now();
        let mut s = TrackedSpring2::settled(Vector2 { x: 288.0, y: 34.0 });
        s.retarget(Spring::Open, Vector2 { x: 438.0, y: 486.0 }, t0);
        let t1 = t0 + Duration::from_millis(100);
        let v_mid = s.retarget(Spring::Close, Vector2 { x: 288.0, y: 34.0 }, t1);
        assert!(v_mid.y > 500.0, "vận tốc lúc đảo chiều phải dương lớn: {}", v_mid.y);
        let (p_after, _) = s.current(t1 + Duration::from_millis(8));
        assert!(p_after.y > s.x0.y, "phải tiếp tục trôi thêm theo đà");
        assert!(s.is_settled(t1 + Duration::from_secs(2)));
    }

    #[test]
    fn spring_modes_and_speeds_scale_period_damping_and_converge() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                set_tune(false, 1.0);
            }
        }
        let _reset = Reset;

        let all = [Spring::Press, Spring::Slide, Spring::Follow, Spring::Open, Spring::Close];
        for smooth in [false, true] {
            for speed in [1.35_f32, 1.0, 0.72] {
                set_tune(smooth, speed);
                for sp in all {
                    let (base_p, base_d) = sp.base_params();
                    let (p, d) = sp.params();
                    assert!((p - base_p * speed).abs() < 1e-5, "{sp:?} smooth={smooth} speed={speed}");
                    let want_d = if smooth { 1.0 } else { base_d };
                    assert!((d - want_d).abs() < 1e-5, "{sp:?} smooth={smooth} speed={speed}");

                    let ms = sp.max_settle_ms();
                    let want_ms = (sp.base_max_settle_ms() as f32 * speed).ceil() as u64;
                    assert_eq!(ms, want_ms, "{sp:?} speed={speed}");

                    // Kiểm tra mọi kiểu lò xo tới đúng đích và kiểu êm không nảy quá đích.
                    let steps = 40;
                    for i in 1..=steps {
                        let t = (ms as f32 / 1000.0) * (i as f32 / steps as f32);
                        let (x, _) = sp.sample(0.0, 0.0, 100.0, t);
                        if smooth {
                            assert!(x <= 100.0 + 1e-3, "{sp:?} êm không được nảy quá đích: x={x} tại t={t}");
                        }
                    }
                    let (xf, vf) = sp.sample(0.0, 0.0, 100.0, ms as f32 / 1000.0);
                    assert!(
                        (xf - 100.0).abs() < 0.5 && vf.abs() < 4.0,
                        "{sp:?} smooth={smooth} speed={speed} chưa lắng tại {ms}ms: x={xf}, v={vf}"
                    );
                }
            }
        }
    }
}
