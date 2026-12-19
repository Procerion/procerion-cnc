//! Streaming interpretation of Procerion's supported G-code dialect.
use std::io::{BufRead, Read};

const MAX_BLOCK_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy)]
pub struct Settings {
    /// Program-coordinate travel ranges in X/Y/Z order. None disables an axis.
    pub axes: [Option<[f64; 2]>; 3],
    pub rapid_mm_min: u32,
    pub check_travel: bool,
    /// Optional arc tessellation quota for callers that retain a preview in memory.
    pub arc_preview_limit: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    Rapid,
    Feed,
    Dwell,
}

impl SegmentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rapid => "Rapid positioning",
            Self::Feed => "Linear feed",
            Self::Dwell => "Programmed dwell",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Segment {
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub kind: SegmentKind,
    pub feed: f64,
    pub line: usize,
    pub seconds: f64,
    pub end_seconds: f64,
}
impl Segment {
    pub fn length(&self) -> f64 {
        self.from
            .iter()
            .zip(self.to)
            .map(|(from, to)| (to - from).powi(2))
            .sum::<f64>()
            .sqrt()
    }
}

pub fn words(text: &str) -> Result<Vec<(char, f64)>, String> {
    let mut cleaned = String::new();
    let mut comment = false;
    for c in text.chars() {
        if c == ';' && !comment {
            break;
        }
        match c {
            '(' if !comment => comment = true,
            ')' if comment => comment = false,
            '(' | ')' => return Err("Unbalanced or nested comment.".into()),
            _ if !comment => cleaned.push(c),
            _ => {}
        }
    }
    if comment {
        return Err("Unclosed comment.".into());
    }
    let text = cleaned.trim();
    if text.is_empty() || text == "%" {
        return Ok(Vec::new());
    }
    let chars: Vec<_> = text.chars().collect();
    let mut at = 0;
    let mut result = Vec::new();
    while at < chars.len() {
        if chars[at].is_whitespace() {
            at += 1;
            continue;
        }
        let letter = chars[at].to_ascii_uppercase();
        if !letter.is_ascii_uppercase() {
            return Err("Expected a G-code word.".into());
        }
        at += 1;
        let start = at;
        while at < chars.len()
            && (chars[at].is_ascii_digit() || ['.', '+', '-'].contains(&chars[at]))
        {
            at += 1;
        }
        let number: String = chars[start..at].iter().collect();
        let value = number
            .parse::<f64>()
            .map_err(|_| format!("Invalid {letter} value."))?;
        if !value.is_finite() || value.abs() > 1000000. {
            return Err("Value is outside the preview range.".into());
        }
        result.push((letter, value));
    }
    Ok(result)
}
fn radius_arc_offset(
    from: [f64; 3],
    to: [f64; 3],
    plane: [usize; 3],
    signed_radius: f64,
    clockwise: bool,
) -> Result<[f64; 2], String> {
    let [u, v, _] = plane;
    let delta = [to[u] - from[u], to[v] - from[v]];
    let chord = delta[0].hypot(delta[1]);
    let radius = signed_radius.abs();
    if chord == 0. || radius == 0. {
        return Err(
            "An R arc requires a nonzero radius and distinct endpoints in the selected plane."
                .into(),
        );
    }
    let half = chord / 2.;
    if half > radius {
        return Err("The R arc radius is smaller than half the endpoint distance.".into());
    }
    let height = ((radius - half) * (radius + half)).sqrt();
    let side = if clockwise == (signed_radius > 0.) {
        -1.
    } else {
        1.
    };
    Ok([
        delta[0] / 2. - side * height * delta[1] / chord,
        delta[1] / 2. + side * height * delta[0] / chord,
    ])
}

/// The points of an arc (each with its share of the arc) and the length of the arc.
type ArcPoints = (Vec<(f64, [f64; 3])>, f64);
/// Resolve an arc into shared preview/runtime chord endpoints and arc angles.
fn arc_points(
    from: [f64; 3],
    to: [f64; 3],
    plane: [usize; 3],
    offset: [f64; 2],
    clockwise: bool,
    turns: u32,
) -> Result<ArcPoints, String> {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let [u, v, w] = plane;
    let center = [from[u] + offset[0], from[v] + offset[1]];
    let radius = offset[0].hypot(offset[1]);
    let end_radius = (to[u] - center[0]).hypot(to[v] - center[1]);
    if radius <= 0.
        || end_radius <= 0.
        || (radius - end_radius).abs() > 0.005_f64.min(radius * 0.01)
    {
        return Err("G2/G3 requires matching start/end radii (within 0.005 mm and 1%).".into());
    }
    let start = (-offset[1]).atan2(-offset[0]);
    let end = (to[v] - center[1]).atan2(to[u] - center[0]);
    let direction = if clockwise { -1. } else { 1. };
    let base_sweep = if from[u] == to[u] && from[v] == to[v] {
        TAU
    } else {
        ((end - start) * direction).rem_euclid(TAU)
    };
    if base_sweep <= 1e-12 {
        return Err("G2/G3 sweep is too small or ambiguous.".into());
    }
    let sweep = base_sweep + f64::from(turns - 1) * TAU;
    // Bound chord error to 0.05 mm, cap angular increments at 10 degrees,
    // and include interior cardinal extrema for travel and work-offset checks.
    let angular_step =
        (4. * (0.05 / (2. * radius)).min(1.).sqrt().asin()).min(10.0_f64.to_radians());
    let count = (sweep / angular_step).ceil() as usize;
    if count > 4096 {
        return Err("G2/G3 arc exceeds the preview subdivision limit.".into());
    }
    let mut angles: Vec<_> = (1..count)
        .map(|index| sweep * index as f64 / count as f64)
        .collect();
    for index in 0..4 {
        let first = ((FRAC_PI_2 * f64::from(index) - start) * direction).rem_euclid(TAU);
        for turn in 0..turns {
            let offset = first + f64::from(turn) * TAU;
            if offset > 1e-10 && offset < sweep - 1e-10 {
                angles.push(offset);
            }
        }
    }
    angles.sort_by(f64::total_cmp);
    angles.dedup_by(|a, b| (*a - *b).abs() < 1e-10);
    let mut points: Vec<_> = angles
        .into_iter()
        .map(|offset| {
            let (sin, cos) = (start + offset * direction).sin_cos();
            let mut point = from;
            point[u] = center[0] + radius * cos;
            point[v] = center[1] + radius * sin;
            point[w] = from[w] + (to[w] - from[w]) * (offset / sweep);
            (offset, point)
        })
        .collect();
    points.push((sweep, to));
    Ok((points, radius.hypot((to[w] - from[w]) / sweep)))
}

/// Interpret source blocks in order and send each planned segment to the caller.
/// Segments may be emitted before a later block fails. A job loader should only
/// make staged segments available for execution after this returns successfully.
pub fn interpret(
    mut input: impl BufRead,
    settings: Settings,
    mut emit: impl FnMut(Segment) -> Result<(), String>,
) -> Result<f64, String> {
    if !(1..=50_000).contains(&settings.rapid_mm_min) {
        return Err("Rapid feed is outside the supported range.".into());
    }
    for [low, high] in settings.axes.into_iter().flatten() {
        if !low.is_finite() || !high.is_finite() || low > high {
            return Err("Invalid axis travel limits.".into());
        }
    }
    let mut point = [0.; 3];
    let mut mode = None;
    let mut plane = [0, 1, 2];
    let mut units = None;
    let mut absolute = None;
    let mut feed = None;
    let mut segment_count = 0_usize;
    let mut block_bytes = Vec::new();
    let mut seconds = 0.;
    let mut header_allowed = true;
    for line in 0.. {
        let fail = |e: String| format!("Line {}: {e}", line + 1);
        block_bytes.clear();
        let count = (&mut input)
            .take(MAX_BLOCK_BYTES as u64 + 3)
            .read_until(b'\n', &mut block_bytes)
            .map_err(|error| fail(format!("Could not read G-code: {error}")))?;
        if count == 0 {
            break;
        }
        let bytes = block_bytes.strip_suffix(b"\n").unwrap_or(&block_bytes);
        let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        if bytes.len() > MAX_BLOCK_BYTES {
            return Err(fail("G-code block exceeds 512 KiB.".into()));
        }
        let mut text =
            std::str::from_utf8(bytes).map_err(|_| fail("Use UTF-8 or ASCII G-code.".into()))?;
        if line == 0 {
            text = text.trim_start_matches('\u{feff}');
        }
        if text.contains('\0') {
            return Err(fail("G-code contains a null character.".into()));
        }
        let mut send = |segment| {
            emit(segment).map_err(fail)?;
            Ok::<(), String>(())
        };
        let mut target = point;
        let mut axes = std::collections::BTreeSet::new();
        let mut motion_word = false;
        let mut plane_word = None;
        let mut center = [None; 3];
        let mut radius_word = None;
        let mut feed_word = None;
        let mut units_word = None;
        let mut distance_word = None;
        let mut program_end = false;
        let mut dwell = false;
        let mut p_word = None;
        let block = words(text).map_err(fail)?;
        if block.is_empty() {
            continue;
        }
        if block.iter().any(|&(letter, _)| letter == 'O') {
            match block.as_slice() {
                [('O', value)] if header_allowed && *value >= 0. && value.fract() == 0. => {
                    header_allowed = false;
                    continue;
                }
                _ => return Err(fail("An O program number must be a single non-negative integer header before executable blocks.".into())),
            }
        }
        header_allowed = false;
        for (letter, value) in block {
            match letter {
                'N' if value >= 0. && value.fract() == 0. => {}
                'G' => {
                    if matches!(value, 0. | 1. | 2. | 3. | 80.) {
                        if motion_word {
                            return Err(fail("Multiple motion commands on one line.".into()));
                        }
                        motion_word = true;
                        mode = (value != 80.).then_some(value as u8);
                    } else {
                        match value {
                            4. if !dwell => dwell = true,
                            4. => return Err(fail("Duplicate G4 command.".into())),
                            20. | 21. => {
                                if units_word
                                    .replace(if value == 20. { 25.4 } else { 1. })
                                    .is_some()
                                {
                                    return Err(fail("Multiple unit commands on one line.".into()));
                                }
                            }
                            90. | 91. => {
                                if distance_word.replace(value == 90.).is_some() {
                                    return Err(fail(
                                        "Multiple distance modes on one line.".into(),
                                    ));
                                }
                            }
                            17. | 18. | 19. => {
                                // Right-handed order as seen from the positive normal.
                                let axes = match value as u8 {
                                    18 => [2, 0, 1],
                                    19 => [1, 2, 0],
                                    _ => [0, 1, 2],
                                };
                                if plane_word.replace(axes).is_some() {
                                    return Err(fail(
                                        "Multiple plane commands on one line.".into(),
                                    ));
                                }
                            }
                            // The preview has one work coordinate system and no cutter or tool compensation.
                            40. | 49. | 54. | 94. => {}
                            _ => {
                                return Err(fail(format!(
                                    "G{value} is not supported in this preview."
                                )))
                            }
                        }
                    }
                }
                'P' => {
                    if p_word.replace(value).is_some() {
                        return Err(fail("Duplicate P word.".into()));
                    }
                }
                'F' => {
                    if feed_word.replace(value).is_some() {
                        return Err(fail("Duplicate feed word.".into()));
                    }
                }
                // Spindle commands do not change the programmed path geometry.
                'M' if matches!(value, 3. | 4. | 5.) => {}
                'M' if matches!(value, 2. | 30.) => program_end = true,
                'S' if value >= 0. => {}
                'R' => {
                    if radius_word.replace(value).is_some() {
                        return Err(fail("Duplicate R word.".into()));
                    }
                }
                'I' | 'J' | 'K' => {
                    if center[(letter as u8 - b'I') as usize]
                        .replace(value)
                        .is_some()
                    {
                        return Err(fail(format!("Duplicate {letter} word.")));
                    }
                }
                'X' | 'Y' | 'Z' => {
                    if !axes.insert(letter) {
                        return Err(fail("Duplicate axis word.".into()));
                    }
                    target[match letter {
                        'X' => 0,
                        'Y' => 1,
                        _ => 2,
                    }] = value;
                }
                _ => {
                    return Err(fail(format!(
                        "{letter} is not supported in the offline preview."
                    )))
                }
            }
        }
        if let Some(scale) = units_word {
            if units.unwrap_or(1.) != scale {
                feed = None;
            }
            units = Some(scale);
        }
        if let Some(value) = feed_word {
            let rate = value * units.unwrap_or(1.);
            if !(1. ..=50000.).contains(&rate) {
                return Err(fail("Feed must be 1–50000 mm/min.".into()));
            }
            feed = Some(rate);
        }
        if let Some(mode) = distance_word {
            absolute = Some(mode);
        }
        if let Some(value) = plane_word {
            plane = value;
        }
        let arc = matches!(mode, Some(2 | 3));
        let has_center = center.iter().any(Option::is_some);
        if (has_center || radius_word.is_some()) && (!arc || dwell) {
            return Err(fail("I/J/K or R requires a G2/G3 motion block.".into()));
        }
        if has_center && radius_word.is_some() {
            return Err(fail(
                "Choose I/J/K center offsets or R radius for a G2/G3 block.".into(),
            ));
        }
        if dwell {
            if !axes.is_empty() || motion_word {
                return Err(fail(
                    "Put G4 P on a block without motion commands or axis words.".into(),
                ));
            }
            let time = p_word
                .filter(|time| *time >= 0.)
                .ok_or_else(|| fail("G4 requires a non-negative P duration in seconds.".into()))?;
            if time > 0. {
                seconds += time;
                send(Segment {
                    from: point,
                    to: point,
                    kind: SegmentKind::Dwell,
                    feed: 0.,
                    line: line + 1,
                    seconds: time,
                    end_seconds: seconds,
                })?;
                segment_count += 1;
            }
        } else if p_word.is_some() && !arc {
            return Err(fail("P is supported only with G4 or G2/G3.".into()));
        }
        if !axes.is_empty()
            || (!dwell && arc && (has_center || radius_word.is_some() || p_word.is_some()))
        {
            let (Some(scale), Some(is_absolute)) = (units, absolute) else {
                return Err(fail(
                    "Set units (G20/G21) and distance mode (G90/G91) before moving.".into(),
                ));
            };
            for letter in axes {
                let i = match letter {
                    'X' => 0,
                    'Y' => 1,
                    _ => 2,
                };
                let [minimum, maximum] = settings.axes[i]
                    .ok_or_else(|| fail(format!("Axis {letter} is not configured.")))?;
                target[i] *= scale;
                if !is_absolute {
                    target[i] += point[i];
                }
                if settings.check_travel && !(minimum..=maximum).contains(&target[i]) {
                    return Err(fail(format!(
                        "{letter} {:.3} mm is outside {:.0} to {:.0} mm. Check Work offset or the configured axis travel.",
                        target[i], minimum, maximum,
                    )));
                }
            }
            let motion =
                mode.ok_or_else(|| fail("Choose G0/G1/G2/G3 before axis words.".into()))?;
            let rapid = motion == 0;
            let rate = if rapid {
                f64::from(settings.rapid_mm_min)
            } else {
                feed.ok_or_else(|| fail("Set F before a feed move.".into()))?
            };
            if arc {
                let axis_names = ["X", "Y", "Z"];
                let [u, v, w] = plane;
                let [Some(u_limits), Some(v_limits)] = [settings.axes[u], settings.axes[v]] else {
                    return Err(fail(
                        "Both axes of the selected arc plane must be configured.".into(),
                    ));
                };
                let turns = p_word.unwrap_or(1.);
                if !(1. ..=32.).contains(&turns) || turns.fract() != 0. {
                    return Err(fail("G2/G3 P must be an integer from 1 to 32.".into()));
                }
                let offsets = if let Some(radius) = radius_word {
                    radius_arc_offset(point, target, plane, radius * scale, motion == 2)
                        .map_err(fail)?
                } else {
                    if !has_center || center[w].is_some() {
                        return Err(fail("G2/G3 requires R or center offsets in the selected plane (G17 I/J, G18 I/K, G19 J/K).".into()));
                    }
                    [u, v].map(|index| center[index].unwrap_or(0.) * scale)
                };
                let (points, length_per_radian) =
                    arc_points(point, target, plane, offsets, motion == 2, turns as u32)
                        .map_err(fail)?;
                if settings
                    .arc_preview_limit
                    .is_some_and(|limit| segment_count.saturating_add(points.len()) > limit)
                {
                    return Err(fail(
                        "Toolpath exceeds the arc preview segment limit.".into(),
                    ));
                }
                let mut previous = 0.;
                for (angle, mut end) in points {
                    if settings.check_travel {
                        for (i, [low, high]) in [(u, u_limits), (v, v_limits)] {
                            let name = axis_names[i];
                            if end[i] < low - 1e-8 || end[i] > high + 1e-8 {
                                return Err(fail(format!(
                                    "{name} arc exceeds travel limits {low} to {high} mm."
                                )));
                            }
                            end[i] = end[i].clamp(low, high);
                        }
                    }
                    let time = (angle - previous) * length_per_radian / rate * 60.;
                    seconds += time;
                    send(Segment {
                        from: point,
                        to: end,
                        kind: SegmentKind::Feed,
                        feed: rate,
                        line: line + 1,
                        seconds: time,
                        end_seconds: seconds,
                    })?;
                    segment_count += 1;
                    point = end;
                    previous = angle;
                }
                if program_end {
                    break;
                }
                continue;
            }
            let length = target
                .iter()
                .zip(point)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f64>()
                .sqrt();
            if length > 0. {
                let time = length / rate * 60.;
                seconds += time;
                send(Segment {
                    from: point,
                    to: target,
                    kind: if rapid {
                        SegmentKind::Rapid
                    } else {
                        SegmentKind::Feed
                    },
                    feed: rate,
                    line: line + 1,
                    seconds: time,
                    end_seconds: seconds,
                })?;
                segment_count += 1;
            }
            point = target;
        }
        if program_end {
            break;
        }
    }
    if segment_count == 0 {
        return Err("Add a G0/G1/G2/G3 move or a positive G4 dwell to preview the program.".into());
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    fn settings() -> Settings {
        Settings {
            axes: [Some([0., 600.]), Some([0., 400.]), Some([-5., 295.])],
            rapid_mm_min: 3000,
            check_travel: true,
            arc_preview_limit: None,
        }
    }

    #[test]
    fn streams_more_than_the_editor_limit() {
        let repeats = 60_000;
        let program = format!("G21 G90\n{}M30\n", "G0 X1\nX0\n".repeat(repeats));
        assert!(program.len() > 512 * 1024);
        let mut seen = 0;
        let duration = interpret(
            BufReader::with_capacity(7, program.as_bytes()),
            settings(),
            |segment| {
                seen += 1;
                assert_eq!(segment.line, seen + 1);
                assert_eq!(segment.to[0], (seen % 2) as f64);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(seen, 2 * repeats);
        assert!((duration - seen as f64 * 0.02).abs() < 1e-6);
    }

    #[test]
    fn reports_the_block_and_stops_on_consumer_error() {
        let input = Cursor::new(b"\xef\xbb\xbfG21 G90\r\nG0 X1\r\nG0 X2\r\nG0 X3");
        let mut seen = 0;
        let error = interpret(input, settings(), |segment| {
            seen += 1;
            if segment.line == 3 {
                return Err("storage unavailable".into());
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(seen, 2);
        assert_eq!(error, "Line 3: storage unavailable");
    }
}
