//! Las expresiones de cron, con las reglas de la versión 4 de `cron-parser`, que es la que usa el TypeScript: las que
//! ya están guardadas tienen que seguir corriendo a la misma hora.

use jiff::civil::Time;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan, Unit, ZonedDateTime};
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// Cuántos saltos se dan antes de decidir que la fecha no existe, como un 30 de febrero.
const MAX_STEPS: usize = 10_000;
const HOUR: SignedDuration = SignedDuration::from_hours(1);
const NAMES: [&str; 19] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec", //
    "sun", "mon", "tue", "wed", "thu", "fri", "sat",
];
static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("[a-zA-Z]{3}").expect("the pattern is fixed"));

/// Los valores que acepta un campo. Repetir uno cuenta: de la cantidad depende si el campo restringe algo.
struct Field {
    numbers: Vec<u32>,
    /// Los que llevan una `L`: el último día del mes o, con un número adelante, el último de ese día de la semana.
    last: Vec<String>,
}

impl Field {
    fn has(&self, value: i8) -> bool {
        self.numbers
            .iter()
            .any(|n| i64::from(*n) == i64::from(value))
    }
    fn len(&self) -> usize {
        self.numbers.len() + self.last.len()
    }
}

struct Cron {
    second: Field,
    minute: Field,
    hour: Field,
    day: Field,
    month: Field,
    weekday: Field,
    /// Con `2#3`, el tercero de esos días en el mes.
    nth: Option<i8>,
}

/// Lo que vale un número escrito. Vacío es cero, y uno enorme queda fuera de cualquier rango.
fn number(text: &str) -> Option<u32> {
    if text.is_empty() {
        return Some(0);
    }
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().unwrap_or(u32::MAX))
}

/// `names` son los que se pueden escribir en lugar de un número, y `first` el número del primero.
fn field(
    text: &str,
    (min, max): (u32, u32),
    marks: &str,
    names: &[&str],
    first: usize,
) -> Option<Field> {
    let mut unknown = false;
    let text = NAME.replace_all(text, |found: &Captures| {
        let name = found[0].to_ascii_lowercase();
        let at = names.iter().position(|n| *n == name);
        unknown |= at.is_none();
        at.map_or(String::new(), |at| (at + first).to_string())
    });
    let allowed = |c: char| c.is_ascii_digit() || ",*/-".contains(c) || marks.contains(c);
    if unknown || text.is_empty() || !text.chars().all(allowed) {
        return None;
    }
    let any = if text.contains('*') { "*" } else { "?" };
    let text = text.replace(any, &format!("{min}-{max}"));
    let is_weekday = max == 7;

    let mut out = Field {
        numbers: Vec::new(),
        last: Vec::new(),
    };
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((from, step)) if number(from).is_some() => {
                (format!("{from}-{max}"), number(step)?)
            }
            Some((range, step)) => (range.to_owned(), number(step)?),
            None => (item.to_owned(), 1),
        };
        let mut ends = range.split('-');
        let (from, to) = (ends.next()?, ends.next());
        let Some(to) = to else {
            match number(from) {
                Some(n) if !from.is_empty() && (min..=max).contains(&n) => {
                    out.numbers.push(if is_weekday { n % 7 } else { n });
                }
                None if from.contains('L') => out.last.push(from.to_owned()),
                _ => return None,
            }
            continue;
        };
        let (from, to) = (number(from).filter(|_| !from.is_empty())?, number(to)?);
        if from < min || to > max || from > to || step == 0 {
            return None;
        }
        // El domingo es 0 y también 7. Si ya entró por el final, no vuelve a contar al principio.
        let sunday = is_weekday && to % 7 == 0;
        out.numbers.extend(sunday.then_some(0));
        let start = if sunday && from == 0 {
            from + step
        } else {
            from
        };
        out.numbers.extend((start..=to).step_by(step as usize));
    }
    out.numbers.sort_unstable();
    Some(out)
}

fn parse(text: &str) -> Option<Cron> {
    let text = match text {
        "@yearly" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        other => other,
    };
    let given: Vec<&str> = text.split_whitespace().collect();
    if given.is_empty() || given.len() > 6 {
        return None;
    }
    // Los que faltan son los primeros.
    let mut fields = ["0", "*", "*", "*", "*", "*"];
    fields[6 - given.len()..].copy_from_slice(&given);
    let [second, minute, hour, day, month, weekday] = fields;

    let (weekday, nth) = match weekday.split_once('#') {
        None => (weekday, None),
        Some((day, nth)) if !day.contains([',', '/', '-']) => {
            let nth = nth.parse().ok().filter(|n| (1..=5).contains(n))?;
            (day, Some(nth))
        }
        Some(_) => return None,
    };
    let mut cron = Cron {
        second: field(second, (0, 59), "", &[], 0)?,
        minute: field(minute, (0, 59), "", &[], 0)?,
        hour: field(hour, (0, 23), "", &[], 0)?,
        day: field(day, (1, 31), "?L", &[], 0)?,
        month: field(month, (1, 12), "", &NAMES[..12], 1)?,
        weekday: field(weekday, (0, 7), "?L", &NAMES[12..], 0)?,
        nth,
    };
    // `L` sola no dice qué día de la semana.
    if cron
        .weekday
        .last
        .iter()
        .any(|l| !l.starts_with(|c: char| c.is_ascii_digit()))
    {
        return None;
    }
    if let [month] = cron.month.numbers[..] {
        let days = longest(month);
        if cron.day.numbers.first().is_some_and(|first| *first > days) {
            return None;
        }
        cron.day.numbers.retain(|day| *day <= days);
        cron.day.last.retain(|last| last == "L");
    }
    Some(cron)
}

/// Los días de un mes en su año más largo.
fn longest(month: u32) -> u32 {
    match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Cron {
    fn matches_day(&self, at: &ZonedDateTime) -> bool {
        let weekday = at.weekday().to_sunday_zero_offset();
        let in_last_week = at.day() + 7 > at.days_in_month();
        let day =
            self.day.has(at.day()) || (!self.day.last.is_empty() && at.day() == at.days_in_month());
        let is_last = |l: &String| {
            let day = l.bytes().next().map(|b| (b - b'0') % 7);
            in_last_week && day == u8::try_from(weekday).ok()
        };
        let of_week = self.weekday.has(weekday) || self.weekday.last.iter().any(is_last);
        // Si los dos campos restringen, alcanza con uno. Si uno es `*`, manda el otro.
        let any_day = self.day.len() >= longest(at.month().unsigned_abs().into()) as usize;
        let any_weekday = self.weekday.len() == 8;
        let matches = match (any_day, any_weekday) {
            (_, true) => day,
            (true, false) => of_week,
            (false, false) => day || of_week,
        };
        matches && self.nth.is_none_or(|nth| (at.day() + 6) / 7 == nth)
    }
}

/// La primera vez después de `from`.
pub fn next(text: &str, zone: &TimeZone, from: Timestamp) -> Option<Timestamp> {
    let cron = parse(text)?;
    let mut at = from.to_zoned_datetime(zone.clone());
    // Los cambios de hora. Lo que caía en la hora que no existe corre en la siguiente, y lo que cae en la que se
    // repite corre una sola vez; salvo que corra a toda hora, que entonces no hay nada que correr de lugar.
    let every_hour = cron.hour.len() == 24;
    let (mut skipped, mut repeated) = (None, None);
    for _ in 0..MAX_STEPS {
        if !cron.matches_day(&at) {
            at = midnight(at.checked_add(1.day()).ok()?)?;
            continue;
        }
        if !cron.month.has(at.month()) {
            let next = at.checked_add(1.month()).ok()?;
            at = midnight(next.first_of_month().ok()?)?;
            continue;
        }
        let hour = at.hour();
        let runs = if cron.hour.has(hour) {
            repeated != Some(hour)
        } else {
            skipped == Some(hour) && cron.hour.has(hour - 1)
        };
        let unit = if !runs {
            (skipped, repeated) = (None, None);
            Unit::Hour
        } else if !cron.minute.has(at.minute()) {
            Unit::Minute
        } else if !cron.second.has(at.second()) || at.timestamp() == from {
            Unit::Second
        } else {
            return Some(at.timestamp());
        };
        at = step(&at, unit)?;
        if every_hour {
            continue;
        }
        if at.hour() - hour == 2 {
            skipped = Some(at.hour());
        } else if at.hour() == hour && at.minute() == 0 && at.second() == 0 {
            repeated = Some(hour);
        }
    }
    None
}

fn midnight(at: ZonedDateTime) -> Option<ZonedDateTime> {
    at.with().time(Time::midnight()).build().ok()
}

/// El principio de la hora, el minuto o el segundo que sigue. Se avanza en tiempo real, así que en la hora que se
/// repite se pasa por las dos.
fn step(at: &ZonedDateTime, unit: Unit) -> Option<ZonedDateTime> {
    let length = match unit {
        Unit::Hour => HOUR,
        Unit::Minute => SignedDuration::from_mins(1),
        _ => SignedDuration::from_secs(1),
    };
    let next = at.checked_add(length).ok()?;
    let mut start = next.with().subsec_nanosecond(0);
    if unit != Unit::Second {
        start = start.second(0);
    }
    if unit == Unit::Hour {
        start = start.minute(0);
    }
    let start = start.build().ok()?;
    // Si el cambio de hora no es de una hora entera, el principio puede caer atrás.
    if start <= *at {
        return start.checked_add(HOUR).ok();
    }
    Some(start)
}
