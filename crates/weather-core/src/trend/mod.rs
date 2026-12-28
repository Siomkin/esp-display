//! Two-hour outside-temperature trend ring buffer, Y-axis projection, and
//! wear-leveled NOR-flash trend persistence ring store.

mod buffer;
pub mod store;

pub use buffer::{
    MIN_SPAN_TENTHS, TREND_CAPACITY, TREND_PERIOD_MS, TrendBuffer, YRange, project_point,
    temp_to_tenths,
};
