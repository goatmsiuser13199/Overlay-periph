const CURVE: [(i32, i32); 13] = [
    (4186, 100),
    (4067, 90),
    (3989, 80),
    (3922, 70),
    (3859, 60),
    (3811, 50),
    (3778, 40),
    (3751, 30),
    (3717, 20),
    (3671, 10),
    (3646, 5),
    (3579, 2),
    (3500, 0),
];

pub fn voltage_percent(mv: i32) -> u8 {
    if mv >= CURVE[0].0 {
        return 100;
    }
    if mv <= CURVE[CURVE.len() - 1].0 {
        return 0;
    }
    for pair in CURVE.windows(2) {
        let (v_high, p_high) = pair[0];
        let (v_low, p_low) = pair[1];
        if mv <= v_high && mv >= v_low {
            let span = (v_high - v_low) as f32;
            let t = (mv - v_low) as f32 / span;
            return (p_low as f32 + t * (p_high - p_low) as f32).round() as u8;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors() {
        assert_eq!(voltage_percent(4067), 90);
        assert_eq!(voltage_percent(4186), 100);
        assert_eq!(voltage_percent(3500), 0);
    }
}
