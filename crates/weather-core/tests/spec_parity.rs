//! Integration tests verifying `weather-core` public API parity against all OpenSpec specs.

use weather_core::FixedStr;
use weather_core::backlight::{
    AUTO_LEVEL_INDEX, BOOT_LEVEL_INDEX, BacklightController, InvalidHourError, LEVELS, NightWindow,
    percent_to_duty,
};
use weather_core::button::{ButtonAction, ButtonState, ButtonTracker};
use weather_core::clock::{
    CLOCK_STALE_MS, CivilDate, ClockTracker, DATE_PLACEHOLDER, DATE_STALE_MS, ParseDateError,
    ParseTimeError, Stamped, TIME_PLACEHOLDER, TimeOfDay,
};
use weather_core::dashboard::{
    BacklightChange, Dashboard, DashboardTick, DisplayBootState, RestoreOutcome,
};
use weather_core::layout::{Anchor, RegionRect};
use weather_core::mqtt::{
    BrokerUri, ClientIdError, DEFAULT_MQTT_PORT, UriError, format_client_id, normalize_credential,
    parse_broker_uri,
};
use weather_core::mqtt_session::{Deadline, KeepAlive, SessionAction};
use weather_core::sensors::{
    HUMIDITY_PLACEHOLDER, ILLUMINANCE_PLACEHOLDER, IngestError, IngestOutcome, IngestedValue,
    SENSOR_STALE_MS, SensorField, SensorState, TEMP_PLACEHOLDER, TopicMap, UpdatedFields,
    format_humidity, format_illuminance, format_temperature,
};
use weather_core::trend::{MIN_SPAN_TENTHS, TREND_CAPACITY, TREND_PERIOD_MS, TrendBuffer, YRange};
use weather_core::trend_store::{SavedTrend, TrendRingStore};

const TOPICS: TopicMap<'static> = TopicMap {
    temp_outside: "/devices/outside-sensor/controls/temperature",
    temp_inside: "/devices/inside-sensor/controls/temperature",
    humidity: "/devices/humidity-sensor/controls/humidity",
    illuminance: "/devices/light-sensor/controls/illuminance",
    system_date: "/devices/system_time/controls/current_date",
    system_time: "/devices/system_time/controls/current_time",
};

// Pin Send + Sync + 'static for all public domain types and errors.
const _: () = {
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<BacklightController>();
    assert_send_sync_static::<NightWindow>();
    assert_send_sync_static::<InvalidHourError>();
    assert_send_sync_static::<ButtonTracker>();
    assert_send_sync_static::<ButtonState>();
    assert_send_sync_static::<ButtonAction>();
    assert_send_sync_static::<RegionRect>();
    assert_send_sync_static::<Anchor>();
    assert_send_sync_static::<ClockTracker>();
    assert_send_sync_static::<Dashboard>();
    assert_send_sync_static::<DashboardTick>();
    assert_send_sync_static::<DisplayBootState>();
    assert_send_sync_static::<RestoreOutcome>();
    assert_send_sync_static::<BacklightChange>();
    assert_send_sync_static::<CivilDate>();
    assert_send_sync_static::<TimeOfDay>();
    assert_send_sync_static::<ParseDateError>();
    assert_send_sync_static::<ParseTimeError>();
    assert_send_sync_static::<SensorState>();
    assert_send_sync_static::<IngestError>();
    assert_send_sync_static::<UpdatedFields>();
    assert_send_sync_static::<IngestedValue>();
    assert_send_sync_static::<KeepAlive>();
    assert_send_sync_static::<SessionAction>();
    assert_send_sync_static::<Deadline>();
    assert_send_sync_static::<TrendBuffer>();
    assert_send_sync_static::<YRange>();
    assert_send_sync_static::<SavedTrend>();
    assert_send_sync_static::<TrendRingStore>();
    assert_send_sync_static::<UriError>();
    assert_send_sync_static::<ClientIdError>();
    assert_send_sync_static::<FixedStr<48>>();
};

#[test]
fn end_to_end_boot_to_live_mqtt_to_stale_and_recovery() {
    let mut sensors = SensorState::new();
    let mut clock = ClockTracker::new();
    let mut trend = TrendBuffer::new();
    let mut backlight = BacklightController::new(NightWindow::try_new(22, 8).unwrap());

    // 1. Boot state before any MQTT message arrives
    assert_eq!(LEVELS, [0, 1, 5, 10, 25, 100]);
    assert_eq!(BOOT_LEVEL_INDEX, 2);
    assert_eq!(AUTO_LEVEL_INDEX, 5);
    assert_eq!(backlight.enable_at_boot(), 5);
    assert_eq!(backlight.effective_duty(), 409);

    let snap0 = sensors.snapshot(0);
    let clk0 = clock.update(snap0.system_time, snap0.system_date, 0, 3);
    assert_eq!(clk0.time_text, TIME_PLACEHOLDER);
    assert_eq!(clk0.date_text, DATE_PLACEHOLDER);
    assert_eq!(clk0.local_hour, None);
    assert_eq!(format_temperature(snap0.temp_outside), TEMP_PLACEHOLDER);
    assert_eq!(format_temperature(snap0.temp_inside), TEMP_PLACEHOLDER);
    assert_eq!(format_humidity(snap0.humidity), HUMIDITY_PLACEHOLDER);
    assert_eq!(
        format_illuminance(snap0.illuminance),
        ILLUMINANCE_PLACEHOLDER
    );
    assert!(!trend.poll(snap0.temp_outside, 0));

    // 2. Time arrives before date (22:30 UTC + 3h = 01:30 local, inside night window 22..8)
    assert_eq!(
        sensors.ingest(&TOPICS, TOPICS.system_time, "22:30:45", 10_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::SystemTime
        )))
    );
    let snap1 = sensors.snapshot(10_000);
    let clk1 = clock.update(snap1.system_time, snap1.system_date, 10_000, 3);
    assert_eq!(clk1.time_text, "01:30");
    assert_eq!(clk1.date_text, DATE_PLACEHOLDER);
    assert_eq!(clk1.local_hour, Some(1));
    assert_eq!(backlight.update_local_hour(clk1.local_hour), None); // still at fixed 5%

    // 3. Date arrives (2026-09-25 UTC + 22:30:45 + 15s elapsed = 22:31:00 UTC -> SAT, 26 SEP 01:31)
    assert_eq!(
        sensors.ingest(&TOPICS, TOPICS.system_date, "2026-09-25", 25_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::SystemDate
        )))
    );
    let snap2 = sensors.snapshot(25_000);
    let clk2 = clock.update(snap2.system_time, snap2.system_date, 25_000, 3);
    assert_eq!(clk2.time_text, "01:31");
    assert_eq!(clk2.date_text, "SAT, 26 SEP");

    // 4. User cycles 5% -> 10% -> 25% -> Auto: straight to 1% (duty 81) at 01:31, never 100%
    assert_eq!(backlight.cycle(), 10);
    assert_eq!(backlight.cycle(), 25);
    assert_eq!(backlight.cycle(), 1);
    assert_eq!(backlight.effective_duty(), percent_to_duty(1));
    assert_eq!(backlight.effective_duty(), 81);

    // 5. Sensors publish -> immediate first trend sample captured
    sensors
        .ingest(&TOPICS, TOPICS.temp_outside, "-15.5", 25_000)
        .unwrap();
    sensors
        .ingest(&TOPICS, TOPICS.temp_inside, "22.1", 25_000)
        .unwrap();
    sensors
        .ingest(&TOPICS, TOPICS.humidity, "57", 25_000)
        .unwrap();
    sensors
        .ingest(&TOPICS, TOPICS.illuminance, "1234", 25_000)
        .unwrap();

    let snap3 = sensors.snapshot(25_000);
    assert_eq!(format_temperature(snap3.temp_outside), "-15.5°C");
    assert_eq!(format_temperature(snap3.temp_inside), "22.1°C");
    assert_eq!(format_humidity(snap3.humidity), "Hum: 57%");
    assert_eq!(format_illuminance(snap3.illuminance), "1234 lx");
    assert!(trend.poll(snap3.temp_outside, 25_000));
    assert_eq!(
        trend.y_range(),
        Some(YRange {
            min_tenths: -160,
            max_tenths: -150,
        })
    );

    // 6. Outside sensor drops for 5+ minutes -> stale placeholder + 5 elapsed trend gaps
    let t_stale = 25_000 + SENSOR_STALE_MS;
    let snap4 = sensors.snapshot(t_stale);
    assert_eq!(format_temperature(snap4.temp_outside), TEMP_PLACEHOLDER);
    assert!(trend.poll(snap4.temp_outside, t_stale));
    for idx in (TREND_CAPACITY - 5)..TREND_CAPACITY {
        assert_eq!(trend.get(idx), Some(None));
    }
    assert_eq!(trend.get(TREND_CAPACITY - 6), Some(Some(-155)));

    // 7. Clock outage > 60 min -> --:-- while date and night-mode hour are preserved
    let t_clock_stale = 10_000 + CLOCK_STALE_MS + 60_000;
    let snap5 = sensors.snapshot(t_clock_stale);
    let clk5 = clock.update(snap5.system_time, snap5.system_date, t_clock_stale, 3);
    assert_eq!(clk5.time_text, TIME_PLACEHOLDER);
    assert_eq!(clk5.date_text, "SAT, 26 SEP");
    assert_eq!(clk5.local_hour, Some(1));
    assert_eq!(backlight.update_local_hour(clk5.local_hour), None);
    assert_eq!(backlight.effective_percent(), 1);

    // 8. Morning arrives (2026-09-26 05:00 UTC + 3h = 08:00 local) -> auto backlight returns to 100%
    sensors
        .ingest(
            &TOPICS,
            TOPICS.system_date,
            "2026-09-26",
            t_clock_stale + 1_000,
        )
        .unwrap();
    sensors
        .ingest(&TOPICS, TOPICS.system_time, "05:00", t_clock_stale + 1_000)
        .unwrap();
    let snap6 = sensors.snapshot(t_clock_stale + 1_000);
    let clk6 = clock.update(
        snap6.system_time,
        snap6.system_date,
        t_clock_stale + 1_000,
        3,
    );
    assert_eq!(clk6.time_text, "08:00");
    assert_eq!(clk6.date_text, "SAT, 26 SEP");
    assert_eq!(backlight.update_local_hour(clk6.local_hour), Some(100));
    assert_eq!(backlight.effective_duty(), 8191);
}

#[test]
fn negative_temperature_trend_min_span_and_gap_preservation() {
    let mut trend = TrendBuffer::new();
    let mut now = 0_u64;
    assert!(trend.poll(Some(-15.5), now));
    now += TREND_PERIOD_MS;
    assert!(trend.poll(Some(-15.2), now));
    now += TREND_PERIOD_MS;
    assert!(trend.poll(None, now));

    let range = trend.y_range().unwrap();
    assert!(range.span_tenths() >= MIN_SPAN_TENTHS);
    assert_eq!(
        range,
        YRange {
            min_tenths: -159,
            max_tenths: -148,
        }
    );
    assert_eq!(trend.get(TREND_CAPACITY - 1), Some(None));
    assert_eq!(trend.get(TREND_CAPACITY - 2), Some(Some(-152)));
    assert_eq!(trend.get(TREND_CAPACITY - 3), Some(Some(-155)));
}

#[test]
fn date_staleness_boundary_is_25_hours() {
    let date = CivilDate::try_new(2026, 9, 25).unwrap();
    let stamped = Stamped::new(date, 1_000);
    assert!(stamped.is_fresh(1_000 + DATE_STALE_MS - 1, DATE_STALE_MS));
    assert!(!stamped.is_fresh(1_000 + DATE_STALE_MS, DATE_STALE_MS));
}

#[test]
fn mqtt_uri_client_id_and_credentials_contract() {
    assert_eq!(
        parse_broker_uri("mqtt://192.168.1.100"),
        Ok(BrokerUri {
            host: "192.168.1.100",
            port: DEFAULT_MQTT_PORT,
        })
    );
    assert_eq!(
        parse_broker_uri("mqtt://home.lan:1884"),
        Ok(BrokerUri {
            host: "home.lan",
            port: 1884,
        })
    );
    assert!(parse_broker_uri("mqtts://home.lan:8883").is_err());

    let id1 = format_client_id("wirenboard", [0x10, 0x20, 0x30, 0x00, 0xAB, 0xCD]).unwrap();
    let id2 = format_client_id("wirenboard", [0x10, 0x20, 0x30, 0x00, 0xAB, 0xCE]).unwrap();
    assert_eq!(id1, "wirenboard-00abcd");
    assert_eq!(id2, "wirenboard-00abce");

    assert_eq!(normalize_credential(""), None);
    assert_eq!(normalize_credential("secret"), Some("secret"));
}

#[test]
fn error_display_messages_are_non_empty_and_clean() {
    let errors: [&dyn core::error::Error; 6] = [
        &InvalidHourError { hour: 25 },
        &ParseDateError::InvalidDay,
        &ParseTimeError::OutOfRange,
        &IngestError::PayloadTooLong { len: 64 },
        &UriError::InvalidPort,
        &ClientIdError::EmptyPrefix,
    ];
    for err in errors {
        let msg = err.to_string();
        assert!(!msg.is_empty());
        assert!(!msg.ends_with('.'));
    }
}
