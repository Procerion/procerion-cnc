//! A CNC job: the G-code program with its moves as the CNC tool interpreted them, and a
//! revision over both. The engine checks it again before it takes it, and plans its own
//! motion from the moves (the seconds are the programmed feed, without acceleration).
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_JOB_BYTES: usize = 256 * 1024;
pub const MAX_SEGMENTS: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    pub to: [f64; 3],
    pub seconds: f64,
    pub line: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dwell: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub schema_version: u32,
    pub title: String,
    pub source: String,
    pub revision: String,
    pub limits_mm: [[f64; 2]; 3],
    pub moves: Vec<Move>,
}

impl Job {
    pub fn new(
        title: String,
        source: String,
        limits_mm: [[f64; 2]; 3],
        moves: Vec<Move>,
    ) -> Result<Self, String> {
        let mut job = Self {
            schema_version: 1,
            title,
            source,
            revision: String::new(),
            limits_mm,
            moves,
        };
        job.revision = job.calculate_revision()?;
        job.validate()?;
        Ok(job)
    }

    fn calculate_revision(&self) -> Result<String, String> {
        let payload = serde_json::to_vec(&(
            self.schema_version,
            &self.title,
            &self.source,
            self.limits_mm,
            &self.moves,
        ))
        .map_err(|error| error.to_string())?;
        Ok(format!("{:x}", Sha256::digest(payload)))
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || self.title.trim().is_empty()
            || self.title.len() > 512
            || self.source.contains('\0')
            || self.moves.is_empty()
            || self.moves.len() > MAX_SEGMENTS
        {
            return Err("Unsupported CNC job format or size.".into());
        }
        if self.limits_mm.iter().any(|&[low, high]| {
            !(-100_000. ..=0.).contains(&low) || !(0. ..=100_000.).contains(&high)
        }) {
            return Err("Invalid simulation axis limits.".into());
        }
        let line_count = self.source.lines().count();
        let mut last = 0;
        let mut point = [0.; 3];
        let mut total = 0.;
        for step in &self.moves {
            total += step.seconds;
            if step.line == 0
                || step.line < last
                || step.line > line_count
                || !step.seconds.is_finite()
                || step.seconds <= 0.
                || !total.is_finite()
                || (step.to == point) != step.dwell
                || step
                    .to
                    .iter()
                    .zip(self.limits_mm)
                    .any(|(value, [low, high])| !value.is_finite() || !(low..=high).contains(value))
            {
                return Err(format!(
                    "Invalid simulation move at source line {}.",
                    step.line
                ));
            }
            point = step.to;
            last = step.line;
        }
        if self.revision != self.calculate_revision()? {
            return Err("Simulation job revision does not match its contents.".into());
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_JOB_BYTES {
            return Err("Simulation job exceeds 256 KiB.".into());
        }
        let job: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        job.validate()?;
        Ok(job)
    }

    pub fn sample(&self, mut elapsed: f64) -> Sample {
        let mut from = [0.; 3];
        for step in &self.moves {
            if elapsed < step.seconds {
                let fraction = (elapsed / step.seconds).clamp(0., 1.);
                return Sample {
                    line: Some(step.line),
                    dwell: step.dwell,
                    position: std::array::from_fn(|i| from[i] + (step.to[i] - from[i]) * fraction),
                };
            }
            elapsed -= step.seconds;
            from = step.to;
        }
        Sample {
            line: None,
            dwell: false,
            position: from,
        }
    }
}

pub struct Sample {
    pub line: Option<usize>,
    pub dwell: bool,
    pub position: [f64; 3],
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_round_trip_preserves_revision_lines_and_interpolated_position() {
        let job = Job::new(
            "Example".into(),
            "G21 G90\nG1 X10 F60\nG1 X20".into(),
            [[0., 100.]; 3],
            vec![
                Move { to: [10., 0., 0.], seconds: 10., line: 2, dwell: false },
                Move { to: [20., 0., 0.], seconds: 10., line: 3, dwell: false },
            ],
        )
        .unwrap();
        let mut restored = Job::decode(&serde_json::to_vec(&job).unwrap()).unwrap();
        assert_eq!(restored.revision, job.revision);
        assert_eq!(restored.sample(5.).position[0], 5.);
        assert_eq!(restored.sample(10.).line, Some(3));
        assert_eq!(restored.sample(20.).line, None);
        assert_eq!(restored.sample(20.).position[0], 20.);
        restored.source.push_str("\nM30");
        assert!(restored.validate().is_err());
    }

    #[test]
    fn a_dwell_keeps_its_position_and_a_move_that_stands_still_is_refused() {
        let moves = vec![
            Move { to: [10., 0., 0.], seconds: 1., line: 1, dwell: false },
            Move { to: [10., 0., 0.], seconds: 2., line: 2, dwell: true },
            Move { to: [20., 0., 0.], seconds: 1., line: 3, dwell: false },
        ];
        let source = "G0 X10\nG4 P2\nG1 X20".to_owned();
        let job = Job::new("Dwell".into(), source.clone(), [[0., 100.]; 3], moves.clone()).unwrap();
        assert!(job.sample(2.).dwell);
        let mut invalid = moves;
        invalid[1].to[0] = 11.;
        assert!(Job::new("Invalid".into(), source, [[0., 100.]; 3], invalid).is_err());
    }
}
