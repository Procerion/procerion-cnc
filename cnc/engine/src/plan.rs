//! The motion plan: the job's moves from where the machine stands, with acceleration and
//! look-ahead.
//!
//! Each straight move gets a trapezoidal speed profile (accelerate, cruise, decelerate). The
//! speed through a corner follows the junction deviation (as in Grbl): the sharper the corner,
//! the slower; a dwell, a reversal and the program's end are passed at standstill. A backward and
//! a forward pass make every corner speed reachable within the moves around it.
//!
//! The plan is a function of *plan time* τ. The engine runs it with a scale `s` (the feed
//! override, 0 during a hold) as dτ/dt = s, so the path never changes with the override; only
//! the speed along it does. For that to stay within the axes' limits, half of each acceleration
//! is reserved for the changes of `s`: the plan accelerates with a / (2 s_max²) and cruises at
//! most at v / s_max, and [`Plan::ramp`] is the fastest change of `s` per second that keeps the
//! acceleration it causes within the other half. A hold therefore stops along the path within
//! the axes' acceleration, whatever the override.
use crate::job::Move;

/// What the axes can do, in mm and seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// The highest speed of each axis (X, Y, Z), mm/s.
    pub velocity: [f64; 3],
    /// The highest acceleration of each axis, mm/s².
    pub acceleration: [f64; 3],
    /// How far the path may deviate from a corner when it is passed at speed, mm.
    pub junction_deviation: f64,
    /// The highest feed override, as a factor (1.2 = 120 %).
    pub max_override: f64,
}

#[derive(Clone, Debug)]
enum Kind {
    Dwell,
    Line {
        from: [f64; 3],
        unit: [f64; 3],
        length: f64,
        v0: f64,
        peak: f64,
        acceleration: f64,
        /// The durations of the acceleration and the cruise.
        t1: f64,
        t2: f64,
    },
}

/// One move of the plan.
#[derive(Clone, Debug)]
struct Piece {
    /// The job's move it comes from, and its source line.
    step: usize,
    line: usize,
    /// Its start and its length in plan time.
    start: f64,
    duration: f64,
    to: [f64; 3],
    kind: Kind,
}

/// Where the plan is at a plan time.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub position: [f64; 3],
    /// The job's move and its source line; `None` past the end.
    pub step: Option<usize>,
    pub line: Option<usize>,
    pub dwell: bool,
    /// The speed along the path at override 100 %, mm/s.
    pub speed: f64,
}

/// The planned motion of a job.
#[derive(Clone, Debug)]
pub struct Plan {
    start: [f64; 3],
    pieces: Vec<Piece>,
    total: f64,
    ramp: f64,
    s_max: f64,
}

const TINY: f64 = 1e-9;

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

impl Limits {
    pub fn check(&self) -> Result<(), String> {
        if self
            .velocity
            .iter()
            .chain(&self.acceleration)
            .any(|v| !v.is_finite() || *v <= 0.)
        {
            return Err("Each axis needs a speed and an acceleration above 0.".into());
        }
        if !(0.001..=10.).contains(&self.junction_deviation) {
            return Err("The junction deviation must be 0.001–10 mm.".into());
        }
        if !(1. ..=2.).contains(&self.max_override) {
            return Err("The highest feed override must be 100–200 %.".into());
        }
        Ok(())
    }
}

/// A straight move before the speeds at its ends are known.
struct Straight {
    index: usize,
    from: [f64; 3],
    unit: [f64; 3],
    length: f64,
    /// The cruise speed and the acceleration the plan uses.
    cruise: f64,
    acceleration: f64,
    /// Whether the next piece is a straight move that follows without a stop.
    joined: bool,
}

impl Plan {
    /// Plans `moves` from `start`. The moves are checked by the job; a move of no length (the
    /// machine already stands at its end) takes no time.
    pub fn new(start: [f64; 3], moves: &[Move], limits: &Limits) -> Result<Self, String> {
        limits.check()?;
        let s_max = limits.max_override;
        // The pieces in order, with the straight ones' figures beside them.
        let mut straights: Vec<Straight> = Vec::new();
        let mut order: Vec<Result<usize, (usize, f64)>> = Vec::new(); // Ok(straight) / Err((step, dwell s))
        let mut from = start;
        for (step, item) in moves.iter().enumerate() {
            if item.dwell {
                order.push(Err((step, item.seconds)));
                continue;
            }
            let delta: [f64; 3] = std::array::from_fn(|i| item.to[i] - from[i]);
            let length = dot(delta, delta).sqrt();
            if length < TINY {
                continue;
            }
            let unit = delta.map(|d| d / length);
            let mut cap = f64::INFINITY;
            let mut acceleration = f64::INFINITY;
            for ((share, velocity), most) in unit.iter().map(|u| u.abs()).zip(limits.velocity).zip(limits.acceleration) {
                if share > TINY {
                    cap = cap.min(velocity / share);
                    acceleration = acceleration.min(most / share);
                }
            }
            let programmed = length / item.seconds;
            if let Some(Ok(previous)) = order.last() {
                straights[*previous].joined = true;
            }
            order.push(Ok(straights.len()));
            straights.push(Straight {
                index: step,
                from,
                unit,
                length,
                cruise: programmed.min(cap / s_max),
                acceleration: acceleration / (2. * s_max * s_max),
                joined: false,
            });
            from = item.to;
        }
        // The speed at the end of each straight move (0 unless it joins the next).
        let mut ends: Vec<f64> = (0..straights.len())
            .map(|k| {
                let here = &straights[k];
                if !here.joined {
                    return 0.;
                }
                let next = &straights[k + 1];
                let cos = dot(here.unit, next.unit).clamp(-1., 1.);
                let cap = here.cruise.min(next.cruise);
                if cos > 1. - 1e-9 {
                    return cap;
                }
                let sin_half = (0.5 * (1. + cos)).sqrt();
                let a = here.acceleration.min(next.acceleration);
                (a * limits.junction_deviation * sin_half / (1. - sin_half))
                    .sqrt()
                    .min(cap)
            })
            .collect();
        let begins = |ends: &[f64], k: usize| {
            if k > 0 && straights[k - 1].joined {
                ends[k - 1]
            } else {
                0.
            }
        };
        // Backward: each move must be able to slow down to its end speed.
        for k in (0..straights.len()).rev() {
            if k > 0 && straights[k - 1].joined {
                let reach = (ends[k].powi(2) + 2. * straights[k].acceleration * straights[k].length).sqrt();
                ends[k - 1] = ends[k - 1].min(reach);
            }
        }
        // Forward: and speed up from its start speed.
        for k in 0..straights.len() {
            let v0 = begins(&ends, k);
            let reach = (v0.powi(2) + 2. * straights[k].acceleration * straights[k].length).sqrt();
            ends[k] = ends[k].min(reach);
        }
        let mut pieces = Vec::new();
        let mut time = 0.;
        let mut ramp = f64::INFINITY;
        for entry in order {
            match entry {
                Err((step, seconds)) => {
                    pieces.push(Piece {
                        step,
                        line: moves[step].line,
                        start: time,
                        duration: seconds,
                        to: moves[step].to,
                        kind: Kind::Dwell,
                    });
                    time += seconds;
                }
                Ok(k) => {
                    let straight = &straights[k];
                    let (v0, v1, a, length) =
                        (begins(&ends, k), ends[k], straight.acceleration, straight.length);
                    let peak = straight
                        .cruise
                        .min(((2. * a * length + v0 * v0 + v1 * v1) / 2.).sqrt())
                        .max(v0)
                        .max(v1);
                    let d1 = (peak * peak - v0 * v0) / (2. * a);
                    let d3 = (peak * peak - v1 * v1) / (2. * a);
                    let d2 = (length - d1 - d3).max(0.);
                    let (t1, t2, t3) = ((peak - v0) / a, d2 / peak, (peak - v1) / a);
                    let duration = t1 + t2 + t3;
                    ramp = ramp.min(s_max * s_max * a / peak);
                    pieces.push(Piece {
                        step: straight.index,
                        line: moves[straight.index].line,
                        start: time,
                        duration,
                        to: moves[straight.index].to,
                        kind: Kind::Line {
                            from: straight.from,
                            unit: straight.unit,
                            length,
                            v0,
                            peak,
                            acceleration: a,
                            t1,
                            t2,
                        },
                    });
                    time += duration;
                }
            }
        }
        if !time.is_finite() {
            return Err("The motion plan has no finite duration.".into());
        }
        Ok(Self {
            start,
            pieces,
            total: time,
            ramp: if ramp.is_finite() { ramp } else { 10. },
            s_max,
        })
    }

    /// The plan's length in plan time, seconds.
    pub fn total(&self) -> f64 {
        self.total
    }

    /// The fastest change of the scale (override) per second anywhere in the plan.
    pub fn ramp(&self) -> f64 {
        self.ramp
    }

    /// The fastest change of the scale per second at plan time `tau`: what the reserved half
    /// of the acceleration allows at the speed there (at a standstill the scale may jump).
    pub fn ramp_at(&self, tau: f64) -> f64 {
        let index = self.pieces.partition_point(|p| p.start + p.duration <= tau);
        match self.pieces.get(index).map(|p| &p.kind) {
            Some(Kind::Line { acceleration, .. }) => {
                let speed = self.sample(tau).speed;
                (self.s_max * self.s_max * acceleration / speed.max(1e-3)).clamp(self.ramp, 1000.)
            }
            _ => 1000.,
        }
    }

    /// Where the plan is at plan time `tau`.
    pub fn sample(&self, tau: f64) -> Sample {
        let index = self.pieces.partition_point(|p| p.start + p.duration <= tau);
        let Some(piece) = self.pieces.get(index) else {
            let position = self.pieces.last().map_or(self.start, |p| p.to);
            return Sample { position, step: None, line: None, dwell: false, speed: 0. };
        };
        let t = (tau - piece.start).max(0.);
        let (position, speed) = match &piece.kind {
            Kind::Dwell => (piece.to, 0.),
            Kind::Line { from, unit, length, v0, peak, acceleration: a, t1, t2 } => {
                let (distance, speed) = if t < *t1 {
                    (v0 * t + a * t * t / 2., v0 + a * t)
                } else if t < t1 + t2 {
                    let d1 = (peak * peak - v0 * v0) / (2. * a);
                    (d1 + peak * (t - t1), *peak)
                } else {
                    let d1 = (peak * peak - v0 * v0) / (2. * a);
                    let u = t - t1 - t2;
                    (d1 + peak * t2 + peak * u - a * u * u / 2., (peak - a * u).max(0.))
                };
                let distance = distance.clamp(0., *length);
                (std::array::from_fn(|i| from[i] + unit[i] * distance), speed)
            }
        };
        Sample {
            position,
            step: Some(piece.step),
            line: Some(piece.line),
            dwell: matches!(piece.kind, Kind::Dwell),
            speed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn limits() -> Limits {
        Limits {
            velocity: [100., 100., 50.],
            acceleration: [500., 500., 200.],
            junction_deviation: 0.02,
            max_override: 1.2,
        }
    }

    fn line(to: [f64; 3], seconds: f64, line: usize) -> Move {
        Move { to, seconds, line, dwell: false }
    }

    #[test]
    fn a_straight_move_speeds_up_cruises_and_stops_at_its_end() {
        let moves = [line([100., 0., 0.], 2., 1)];
        let plan = Plan::new([0.; 3], &moves, &limits()).unwrap();
        // 50 mm/s programmed, a = 500 / (2 · 1.44).
        let a = 500. / (2. * 1.44);
        let expected = 100. / 50. + 50. / a;
        assert!((plan.total() - expected).abs() < 1e-9, "{}", plan.total());
        assert_eq!(plan.sample(0.).position, [0.; 3]);
        assert!((plan.sample(plan.total() / 2.).speed - 50.).abs() < 1e-9);
        let end = plan.sample(plan.total());
        assert_eq!(end.position, [100., 0., 0.]);
        assert_eq!(end.step, None);
        // Never faster than the axis allows at the highest override.
        let fast = Plan::new([0.; 3], &[line([100., 0., 0.], 0.1, 1)], &limits()).unwrap();
        assert!((fast.sample(fast.total() / 2.).speed - 100. / 1.2).abs() < 1e-9);
    }

    #[test]
    fn the_speed_through_a_corner_follows_its_angle_and_a_reversal_stops() {
        let corner = |to: [f64; 3]| {
            let plan = Plan::new([0.; 3], &[line([10., 0., 0.], 0.2, 1), line(to, 0.2, 2)], &limits()).unwrap();
            // The speed at the end of the first move.
            let boundary = plan.pieces[1].start;
            plan.sample(boundary).speed
        };
        let straight = corner([20., 0., 0.]);
        let right = corner([10., 10., 0.]);
        let reverse = corner([0., 0., 0.]);
        assert!((straight - 50.).abs() < 1e-9, "{straight}");
        assert!(right > 0. && right < straight, "{right}");
        assert!(reverse.abs() < 1e-9, "{reverse}");
        // A dwell between two moves stops the machine.
        let dwell = Plan::new(
            [0.; 3],
            &[line([10., 0., 0.], 0.2, 1), Move { to: [10., 0., 0.], seconds: 1., line: 2, dwell: true }, line([20., 0., 0.], 0.2, 3)],
            &limits(),
        )
        .unwrap();
        let sample = dwell.sample(dwell.pieces[1].start + 0.5);
        assert!(sample.dwell);
        assert_eq!(sample.speed, 0.);
        assert_eq!(sample.position, [10., 0., 0.]);
        assert_eq!(sample.line, Some(2));
    }

    #[test]
    fn the_path_is_continuous_and_within_the_acceleration_of_the_plan() {
        // Many short moves around a circle (as the interpreter gives an arc).
        let moves: Vec<Move> = (1..=72)
            .map(|k| {
                let angle = k as f64 * std::f64::consts::TAU / 72.;
                line([20. * angle.sin(), 20. - 20. * angle.cos(), 0.], 0.02, k)
            })
            .collect();
        let limits = limits();
        let plan = Plan::new([0.; 3], &moves, &limits).unwrap();
        let dt = 0.0005;
        let mut previous = plan.sample(0.);
        let mut tau = dt;
        while tau <= plan.total() {
            let here = plan.sample(tau);
            let jump: f64 = here.position.iter().zip(previous.position).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt();
            // The speed may peak between two samples.
            assert!(jump <= (previous.speed.max(here.speed) + 250. * dt) * dt + 1e-9, "jump {jump} at {tau}");
            let change = (here.speed - previous.speed).abs() / dt;
            // Along the path an axis' acceleration counts by its share of the direction: at
            // most √2 times the axis' own in a plane.
            assert!(change <= 500. / (2. * 1.44) * 2_f64.sqrt() + 1e-3, "{change} at {tau}");
            previous = here;
            tau += dt;
        }
        assert!((plan.sample(plan.total()).position[1]).abs() < 1e-9);
        assert!(plan.sample(plan.total()).position[0].abs() < 1e-9);
    }

    #[test]
    fn the_plan_starts_where_the_machine_stands() {
        let plan = Plan::new([5., 5., 0.], &[line([5., 5., 0.], 1., 1), line([10., 5., 0.], 1., 2)], &limits()).unwrap();
        // The first move is already done; it takes no time.
        assert_eq!(plan.sample(0.).line, Some(2));
        assert_eq!(plan.sample(0.).position, [5., 5., 0.]);
        assert!(Plan::new([0.; 3], &[], &Limits { junction_deviation: 0., ..limits() }).is_err());
    }
}
