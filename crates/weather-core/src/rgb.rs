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
