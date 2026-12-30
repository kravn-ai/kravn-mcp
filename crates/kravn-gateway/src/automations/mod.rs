//! Las automatizaciones: cuándo le toca correr a cada una. Espejo de `computeNextRun`.

mod cron;
pub mod rules;
pub mod runner;

use jiff::civil::DateTime;
use jiff::tz::{TimeZone, TimeZoneDatabase};
use jiff::Timestamp;

/// Cuándo corre de nuevo, después de `from`. `None` si no vuelve a correr por reloj; el error dice qué está mal
/// escrito.
pub fn next_run(
    kind: &str,
    cron: &str,
    run_at: &str,
    timezone: &str,
    from: Timestamp,
) -> Result<Option<String>, &'static str> {
    let zone = zone(timezone);
    let next = match kind {
        "cron" => Some(
            zone.and_then(|zone| cron::next(cron, &zone, from))
                .ok_or("Invalid cron expression.")?,
        ),
        "once" => {
            let at = zone.and_then(|zone| instant(run_at, &zone));
            Some(at.ok_or("Invalid date/time.")?).filter(|at| *at > from)
        }
        _ => None,
    };
    Ok(next.map(|at| format!("{at:.3}")))
}

/// La base de zonas va adentro del ejecutable: la imagen no trae una, y así todas las réplicas usan la misma.
fn zone(name: &str) -> Option<TimeZone> {
    let name = if name.is_empty() { "UTC" } else { name };
    TimeZoneDatabase::bundled().get(name).ok()
}

/// La fecha que se elige en la pantalla no dice de qué zona es: es la de la automatización.
fn instant(text: &str, zone: &TimeZone) -> Option<Timestamp> {
    let text = text.trim();
    text.parse().ok().or_else(|| {
        let local: DateTime = text.parse().ok()?;
        zone.to_timestamp(local).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Case {
        cron: String,
        timezone: String,
        from: String,
        /// Las que siguen, cada una calculada desde la anterior. Ninguna si la expresión no vale.
        next: Vec<String>,
    }

    /// Grabado con el `cron-parser` del TypeScript: `node parity/vectors/cron.mjs`.
    #[test]
    fn it_runs_when_the_typescript_ran() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../tests/fixtures/cron.json")).unwrap();
        assert!(cases.len() > 500);
        for case in cases {
            let label = format!("{} {} {}", case.cron, case.timezone, case.from);
            let start = case.from.parse().unwrap();
            let run = |from| next_run("cron", &case.cron, "", &case.timezone, from);
            if case.next.is_empty() {
                assert_eq!(run(start), Err("Invalid cron expression."), "{label}");
            }
            let mut from = start;
            for expected in &case.next {
                assert_eq!(run(from), Ok(Some(expected.clone())), "{label}");
                from = expected.parse().unwrap();
            }
        }
    }

    #[test]
    fn once_is_in_the_timezone_of_the_automation() {
        let from = "2026-01-01T00:00:00Z".parse().unwrap();
        let once = |at: &str, zone: &str| next_run("once", "", at, zone, from);
        let at = |text: &str| Ok(Some(text.to_owned()));
        let buenos_aires = "America/Argentina/Buenos_Aires";
        assert_eq!(
            once("2026-03-01T09:00", buenos_aires),
            at("2026-03-01T12:00:00.000Z")
        );
        assert_eq!(once("2026-03-01T09:00", ""), at("2026-03-01T09:00:00.000Z"));
        assert_eq!(
            once("2026-03-01T09:00:00.5+02:00", buenos_aires),
            at("2026-03-01T07:00:00.500Z")
        );
        assert_eq!(once("2025-12-31T09:00", "UTC"), Ok(None));
        for (text, zone) in [
            ("mañana", "UTC"),
            ("", "UTC"),
            ("2026-03-01T09:00", "Marte"),
        ] {
            assert_eq!(once(text, zone), Err("Invalid date/time."), "{text} {zone}");
        }
    }

    #[test]
    fn an_event_never_runs_by_the_clock() {
        let from = Timestamp::UNIX_EPOCH;
        assert_eq!(next_run("event", "* * * * *", "", "UTC", from), Ok(None));
    }
}
