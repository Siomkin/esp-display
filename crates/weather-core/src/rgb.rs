//! 192-step rainbow color wheel and animation cadence for the onboard WS2812 RGB LED.

/// Number of steps in one full R -> G -> B -> R rainbow cycle (64 per segment).
pub const RAINBOW_STEPS: u8 = 192;

/// Frame interval in milliseconds while the rainbow animation is active.
pub const FRAME_INTERVAL_MS: u64 = 20;

/// Computes the `(r, g, b)` color for rainbow step `0..192` (wrapping modulo [`RAINBOW_STEPS`]).
///
/// The color wheel transitions smoothly across three 64-step segments (R -> G, G -> B,
/// B -> R) while keeping total channel sum constant at `195` (`65 * 3`) so perceived
/// brightness stays uniform.
#[must_use]
pub const fn rainbow_color(step: u8) -> (u8, u8, u8) {
    let s = step % RAINBOW_STEPS;
    let k = s % 64;
    let a = (64 - k) * 3;
    let b = (k + 1) * 3;
    match s / 64 {
        0 => (a, b, 0),
        1 => (0, a, b),
        _ => (b, 0, a),
    }
}

/// Advances the rainbow animation step by one, wrapping at [`RAINBOW_STEPS`].
#[must_use]
pub const fn next_step(step: u8) -> u8 {
    ((step % RAINBOW_STEPS) + 1) % RAINBOW_STEPS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_boundaries_match_reference_wheel() {
        assert_eq!(rainbow_color(0), (192, 3, 0));
        assert_eq!(rainbow_color(63), (3, 192, 0));
        assert_eq!(rainbow_color(64), (0, 192, 3));
        assert_eq!(rainbow_color(127), (0, 3, 192));
        assert_eq!(rainbow_color(128), (3, 0, 192));
        assert_eq!(rainbow_color(191), (192, 0, 3));
    }

    #[test]
    fn all_192_steps_preserve_sum_and_single_zero_channel() {
        let mut seen = [(0_u8, 0_u8, 0_u8); RAINBOW_STEPS as usize];

        for step in 0..RAINBOW_STEPS {
            let (r, g, b) = rainbow_color(step);
            let sum = u16::from(r) + u16::from(g) + u16::from(b);
            assert_eq!(sum, 195, "step {step} sum mismatch: ({r}, {g}, {b})");

            match step / 64 {
                0 => {
                    assert!(r > 0 && g > 0 && b == 0, "segment 0 step {step}");
                }
                1 => {
                    assert!(r == 0 && g > 0 && b > 0, "segment 1 step {step}");
                }
                2 => {
                    assert!(r > 0 && g == 0 && b > 0, "segment 2 step {step}");
                }
                _ => unreachable!("step < 192"),
            }

            // Every step in the 192-step cycle produces a distinct color.
            assert!(
                !seen[..usize::from(step)].contains(&(r, g, b)),
                "duplicate color at step {step}: ({r}, {g}, {b})"
            );
            seen[usize::from(step)] = (r, g, b);
        }
    }

    #[test]
    fn next_step_and_rainbow_color_wrap_cleanly() {
        let mut step = 0_u8;
        for expected in 1..RAINBOW_STEPS {
            step = next_step(step);
            assert_eq!(step, expected);
        }
        assert_eq!(next_step(RAINBOW_STEPS - 1), 0);

        // Inputs >= RAINBOW_STEPS wrap safely without u8 overflow
        assert_eq!(rainbow_color(RAINBOW_STEPS), rainbow_color(0));
        assert_eq!(rainbow_color(RAINBOW_STEPS + 63), rainbow_color(63));
        assert_eq!(next_step(RAINBOW_STEPS), 1);
        assert_eq!(next_step(u8::MAX), 64);
    }
}
