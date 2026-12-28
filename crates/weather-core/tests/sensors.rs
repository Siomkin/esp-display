use weather_core::clock::{CivilDate, Stamped, TimeOfDay};
use weather_core::sensors::*;

const TOPICS: TopicMap<'static> = TopicMap {
    temp_outside: "/devices/outside/controls/temperature",
    temp_inside: "/devices/inside/controls/temperature",
    humidity: "/devices/humidity/controls/humidity",
    illuminance: "/devices/light/controls/illuminance",
    system_date: "/devices/time/controls/date",
    system_time: "/devices/time/controls/time",
};

#[test]
fn placeholders_shown_before_first_reading() {
    let state = SensorState::new();
    let snap = state.snapshot(0);
    assert_eq!(format_temperature(snap.temp_outside), "--°C");
    assert_eq!(format_temperature(snap.temp_inside), "--°C");
    assert_eq!(format_humidity(snap.humidity), "Hum: --%");
    assert_eq!(format_illuminance(snap.illuminance), "-- lx");
}

#[test]
fn ingests_and_formats_all_sensor_readings() {
    let mut state = SensorState::new();
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.temp_outside, "23.5", 1_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::TempOutside
        )))
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.temp_inside, " 22.14 \n", 1_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::TempInside
        )))
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.humidity, "57.2", 1_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::Humidity
        )))
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.illuminance, "1234.4", 1_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::Illuminance
        )))
    );

    let snap = state.snapshot(2_000);
    assert_eq!(format_temperature(snap.temp_outside), "23.5°C");
    assert_eq!(format_temperature(snap.temp_inside), "22.1°C");
    assert_eq!(format_humidity(snap.humidity), "Hum: 57%");
    assert_eq!(format_illuminance(snap.illuminance), "1234 lx");
}

#[test]
fn duplicate_topics_update_all_matching_fields_atomically() {
    let aliased = TopicMap {
        temp_outside: "/devices/shared/temp",
        temp_inside: "/devices/shared/temp",
        humidity: "/devices/humidity/controls/humidity",
        illuminance: "/devices/light/controls/illuminance",
        system_date: "/devices/time/controls/date",
        system_time: "/devices/time/controls/time",
    };
    let mut state = SensorState::new();

    let outcome = state
        .ingest(&aliased, "/devices/shared/temp", "21.5", 1_000)
        .unwrap();
    let mut expected = UpdatedFields::empty();
    expected.insert(SensorField::TempOutside);
    expected.insert(SensorField::TempInside);
    assert_eq!(outcome, IngestOutcome::Updated(expected));
    assert_eq!(expected.len(), 2);

    let snap = state.snapshot(1_000);
    assert_eq!(snap.temp_outside, Some(21.5));
    assert_eq!(snap.temp_inside, Some(21.5));

    // Conflicting alias (float + date on the same topic) must not partially update either field.
    let conflicting = TopicMap {
        temp_outside: "/devices/bad",
        system_date: "/devices/bad",
        ..TOPICS
    };
    assert_eq!(
        state.ingest(&conflicting, "/devices/bad", "19.0", 2_000),
        Err(IngestError::InvalidDate)
    );
    assert_eq!(state.snapshot(2_000).temp_outside, Some(21.5));
}

#[test]
fn independent_per_sensor_five_minute_staleness() {
    let mut state = SensorState::new();
    state
        .ingest(&TOPICS, TOPICS.temp_outside, "10.0", 0)
        .unwrap();
    state
        .ingest(&TOPICS, TOPICS.temp_inside, "22.0", 0)
        .unwrap();
    state.ingest(&TOPICS, TOPICS.humidity, "50", 0).unwrap();
    state.ingest(&TOPICS, TOPICS.illuminance, "300", 0).unwrap();

    // Keep other three sensors fresh at 4 minutes
    let t_refresh = 4 * 60 * 1000;
    state
        .ingest(&TOPICS, TOPICS.temp_inside, "22.5", t_refresh)
        .unwrap();
    state
        .ingest(&TOPICS, TOPICS.humidity, "52", t_refresh)
        .unwrap();
    state
        .ingest(&TOPICS, TOPICS.illuminance, "320", t_refresh)
        .unwrap();

    // Just before 5 min: outside temp still fresh
    let before = state.snapshot(SENSOR_STALE_MS - 1);
    assert_eq!(format_temperature(before.temp_outside), "10.0°C");

    // At 5 min: only outside temp goes stale
    let at_5m = state.snapshot(SENSOR_STALE_MS);
    assert_eq!(format_temperature(at_5m.temp_outside), "--°C");
    assert_eq!(format_temperature(at_5m.temp_inside), "22.5°C");
    assert_eq!(format_humidity(at_5m.humidity), "Hum: 52%");
    assert_eq!(format_illuminance(at_5m.illuminance), "320 lx");

    // Sensor comes back immediately on new reading
    let t_back = SENSOR_STALE_MS + 1_000;
    state
        .ingest(&TOPICS, TOPICS.temp_outside, "-4.2", t_back)
        .unwrap();
    let recovered = state.snapshot(t_back);
    assert_eq!(format_temperature(recovered.temp_outside), "-4.2°C");
}

#[test]
fn broker_down_five_minutes_stales_all_four_sensors() {
    let mut state = SensorState::new();
    state
        .ingest(&TOPICS, TOPICS.temp_outside, "15.0", 1_000)
        .unwrap();
    state
        .ingest(&TOPICS, TOPICS.temp_inside, "21.0", 1_000)
        .unwrap();
    state.ingest(&TOPICS, TOPICS.humidity, "45", 1_000).unwrap();
    state
        .ingest(&TOPICS, TOPICS.illuminance, "100", 1_000)
        .unwrap();

    let snap = state.snapshot(1_000 + SENSOR_STALE_MS);
    assert_eq!(snap.temp_outside, None);
    assert_eq!(snap.temp_inside, None);
    assert_eq!(snap.humidity, None);
    assert_eq!(snap.illuminance, None);
}

#[test]
fn rejects_non_finite_empty_and_malformed_floats_without_overwriting() {
    let mut state = SensorState::new();
    state
        .ingest(&TOPICS, TOPICS.temp_outside, "18.5", 1_000)
        .unwrap();

    for bad in [
        "NaN",
        "nan",
        "-NaN",
        "inf",
        "Infinity",
        "-inf",
        "1e40",
        "   ",
        "18.5C",
        "18.5 extra",
        "abc",
    ] {
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.temp_outside, bad, 2_000),
            Err(IngestError::InvalidFloat),
            "expected rejection for {bad:?}"
        );
    }

    // Empty payload is specifically EmptyPayload
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.temp_outside, "", 2_000),
        Err(IngestError::EmptyPayload)
    );

    // Previous valid value was not overwritten
    assert_eq!(state.snapshot(2_000).temp_outside, Some(18.5));
}

#[test]
fn guards_oversized_topics_and_payloads_and_invalid_utf8() {
    let mut state = SensorState::new();
    let topic_127 = "a".repeat(MAX_TOPIC_LEN);
    let topic_128 = "a".repeat(MAX_TOPIC_LEN + 1);
    let payload_63 = "1".repeat(MAX_PAYLOAD_LEN);
    let payload_64 = "1".repeat(MAX_PAYLOAD_LEN + 1);

    assert_eq!(
        state.ingest(&TOPICS, "", "1.0", 0),
        Err(IngestError::EmptyTopic)
    );
    assert_eq!(
        state.ingest(&TOPICS, &topic_127, "1.0", 0),
        Ok(IngestOutcome::UnknownTopic)
    );
    assert_eq!(
        state.ingest(&TOPICS, &topic_128, "1.0", 0),
        Err(IngestError::TopicTooLong { len: 128 })
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.temp_outside, &payload_64, 0),
        Err(IngestError::PayloadTooLong { len: 64 })
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.temp_outside, &payload_63, 0),
        Err(IngestError::InvalidFloat) // 63 ones overflows f32 to inf
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.temp_outside, [0xFF, 0xFE], 0),
        Err(IngestError::InvalidUtf8)
    );
}

#[test]
fn formats_negative_zero_and_extreme_values_safely() {
    assert_eq!(format_temperature(Some(-0.0)), "0.0°C");
    assert_eq!(format_temperature(Some(-0.04)), "0.0°C");
    assert_eq!(format_temperature(Some(-0.05)), "-0.1°C");
    assert_eq!(format_temperature(Some(-40.0)), "-40.0°C");
    assert_eq!(format_temperature(Some(-25.5)), "-25.5°C");
    assert_eq!(format_temperature(Some(-99.9)), "-99.9°C");
    assert_eq!(format_temperature(Some(100.0)), "100.0°C");
    // Out-of-range hardware fault sentinels (DS18B20 -127°C, Modbus -2500°C) fall back to placeholder.
    assert_eq!(format_temperature(Some(-127.0)), "--°C");
    assert_eq!(format_temperature(Some(-2500.0)), "--°C");
    assert_eq!(format_temperature(Some(150.0)), "--°C");
    assert_eq!(format_humidity(Some(-0.0)), "Hum: 0%");
    assert_eq!(format_humidity(Some(-0.4)), "Hum: 0%");
    assert_eq!(format_humidity(Some(-5.0)), "Hum: -5%");
    assert_eq!(format_humidity(Some(-1000.0)), "Hum: --%");
    assert_eq!(format_humidity(Some(1000.0)), "Hum: --%");
    assert_eq!(format_illuminance(Some(-0.0)), "0 lx");
    assert_eq!(format_illuminance(Some(-0.4)), "0 lx");
    assert_eq!(format_illuminance(Some(-12.0)), "-12 lx");
    assert_eq!(format_illuminance(Some(-10_000.0)), "-- lx");
    assert_eq!(format_illuminance(Some(1_000_000.0)), "-- lx");
    assert_eq!(format_illuminance(Some(f32::MAX)), "-- lx");
}

#[test]
fn malformed_date_and_time_do_not_overwrite_prior_valid_readings() {
    let mut state = SensorState::new();
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.system_date, " 2026-09-25 \r\n", 1_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::SystemDate
        )))
    );
    assert_eq!(
        state.ingest(&TOPICS, TOPICS.system_time, " 22:30:15 \n", 1_000),
        Ok(IngestOutcome::Updated(UpdatedFields::single(
            SensorField::SystemTime
        )))
    );

    for bad_date in ["2026-02-29", "not-a-date", "2026-13-01", "   "] {
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.system_date, bad_date, 2_000),
            Err(IngestError::InvalidDate),
            "expected InvalidDate for {bad_date:?}"
        );
    }
    for bad_time in ["24:00", "12:60", "bad", "   "] {
        assert_eq!(
            state.ingest(&TOPICS, TOPICS.system_time, bad_time, 2_000),
            Err(IngestError::InvalidTime),
            "expected InvalidTime for {bad_time:?}"
        );
    }

    let snap = state.snapshot(2_000);
    assert_eq!(
        snap.system_date,
        Some(Stamped::new(
            CivilDate::try_new(2026, 9, 25).unwrap(),
            1_000
        ))
    );
    assert_eq!(
        snap.system_time,
        Some(Stamped::new(TimeOfDay::try_new(22, 30, 15).unwrap(), 1_000))
    );
}
