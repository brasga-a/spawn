//! Log records, structured fields, sinks and the default `stderr` output.

use std::cell::RefCell;
use std::fmt;
use std::io::Write as _;
use std::panic::Location;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::error::{ProfilerError, ProfilerErrorKind};
use crate::level::Level;

/// Value of a structured [`Field`], rendered with `Display` or `Debug`.
#[derive(Clone, Copy)]
pub enum FieldValue<'a> {
    /// Rendered with `{}` (macro syntax `key = value`).
    Display(&'a dyn fmt::Display),
    /// Rendered with `{:?}` (macro syntax `key = ?value`).
    Debug(&'a dyn fmt::Debug),
}

impl fmt::Display for FieldValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Display(value) => fmt::Display::fmt(value, f),
            Self::Debug(value) => fmt::Debug::fmt(value, f),
        }
    }
}

impl fmt::Debug for FieldValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// One structured key-value pair attached to a [`Record`].
#[derive(Debug, Clone, Copy)]
pub struct Field<'a> {
    key: &'static str,
    value: FieldValue<'a>,
}

impl<'a> Field<'a> {
    /// Field rendered with `Display`.
    pub fn display(key: &'static str, value: &'a dyn fmt::Display) -> Self {
        Self {
            key,
            value: FieldValue::Display(value),
        }
    }

    /// Field rendered with `Debug`.
    pub fn debug(key: &'static str, value: &'a dyn fmt::Debug) -> Self {
        Self {
            key,
            value: FieldValue::Debug(value),
        }
    }

    /// Field name, stable for tools that filter on it.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// Field value.
    pub fn value(&self) -> FieldValue<'a> {
        self.value
    }
}

/// One log event, borrowed for the duration of [`Sink::log`].
///
/// Nothing in a record is allocated: the message is pre-parsed
/// [`fmt::Arguments`] and fields borrow the caller's values.
#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    level: Level,
    target: &'a str,
    message: fmt::Arguments<'a>,
    fields: &'a [Field<'a>],
    location: &'static Location<'static>,
}

impl<'a> Record<'a> {
    /// Builds a record; normally done by the log macros.
    pub fn new(
        level: Level,
        target: &'a str,
        message: fmt::Arguments<'a>,
        fields: &'a [Field<'a>],
        location: &'static Location<'static>,
    ) -> Self {
        Self {
            level,
            target,
            message,
            fields,
            location,
        }
    }

    /// Severity.
    pub fn level(&self) -> Level {
        self.level
    }

    /// Subsystem that emitted the record (the module path unless the macro
    /// call passed `target: "..."`).
    pub fn target(&self) -> &'a str {
        self.target
    }

    /// Formatted message, rendered lazily by the sink.
    pub fn message(&self) -> fmt::Arguments<'a> {
        self.message
    }

    /// Structured key-value fields, in call order.
    pub fn fields(&self) -> &'a [Field<'a>] {
        self.fields
    }

    /// Source location of the macro call.
    ///
    /// Not printed by [`StderrSink`] (default output carries no paths);
    /// available to crash reports and developer sinks.
    pub fn location(&self) -> &'static Location<'static> {
        self.location
    }
}

/// Destination of log records (stderr, file, ring buffer, Tracy, editor panel).
///
/// Called on the thread that logged, so implementations must be cheap and must
/// not log themselves.
pub trait Sink: Send + Sync {
    /// Writes one record. Failures are swallowed: logging never fails the
    /// caller.
    fn log(&self, record: &Record<'_>);

    /// Flushes buffered output, if any.
    fn flush(&self) {}
}

static SINK: OnceLock<Box<dyn Sink>> = OnceLock::new();
static STDERR_SINK: StderrSink = StderrSink;
static START: OnceLock<Instant> = OnceLock::new();

/// Installs the process-wide sink. Records logged before this go to
/// [`StderrSink`].
///
/// # Errors
///
/// Returns [`ProfilerErrorKind::SinkAlreadyInstalled`] (`PROF-0001`) if a sink
/// was already installed; the first one stays active.
#[track_caller]
pub fn set_sink(sink: Box<dyn Sink>) -> Result<(), ProfilerError> {
    SINK.set(sink)
        .map_err(|_rejected| ProfilerError::new(ProfilerErrorKind::SinkAlreadyInstalled))
}

/// Flushes the active sink.
pub fn flush() {
    active_sink().flush();
}

fn active_sink() -> &'static dyn Sink {
    match SINK.get() {
        Some(sink) => sink.as_ref(),
        None => &STDERR_SINK,
    }
}

/// Time since the first record or [`uptime`] call in this process.
pub fn uptime() -> Duration {
    START.get_or_init(Instant::now).elapsed()
}

/// Sends a record to the active sink. Called by the log macros after their
/// level check; not part of the stable API.
#[doc(hidden)]
#[track_caller]
pub fn dispatch(level: Level, target: &str, message: fmt::Arguments<'_>, fields: &[Field<'_>]) {
    let record = Record::new(level, target, message, fields, Location::caller());
    active_sink().log(&record);
}

/// Renders `record` as one line, without the trailing newline:
///
/// ```text
/// [   1.250s INFO  spawn_engine::native] scene initialized meshes=3 instances=12
/// ```
///
/// `uptime` is the timestamp printed in the first column.
///
/// # Errors
///
/// Returns the error of `out` or of a field's formatting implementation.
pub fn write_record(
    out: &mut impl fmt::Write,
    record: &Record<'_>,
    uptime: Duration,
) -> fmt::Result {
    write!(
        out,
        "[{:>8.3}s {:<5} {}] {}",
        uptime.as_secs_f64(),
        record.level().as_str(),
        record.target(),
        record.message()
    )?;
    for field in record.fields() {
        write!(out, " {}={}", field.key(), field.value())?;
    }
    Ok(())
}

/// Default sink: one line per record on `stderr` (format of [`write_record`]).
///
/// Each thread reuses one line buffer, so a record costs one `write` call and
/// no allocation once the buffer has grown to the longest line.
#[derive(Debug, Default, Clone, Copy)]
pub struct StderrSink;

/// Longest line buffer kept between records; longer lines shrink it back.
const MAX_RETAINED_LINE_BYTES: usize = 4096;

thread_local! {
    static LINE: RefCell<String> = const { RefCell::new(String::new()) };
}

impl StderrSink {
    fn write_line(line: &mut String, record: &Record<'_>) {
        Self::fill_line(line, record);
        // Nowhere to report a failed stderr write; dropping it is the policy.
        let _ignored = std::io::stderr().lock().write_all(line.as_bytes());
        Self::bound_line(line);
    }

    fn fill_line(line: &mut String, record: &Record<'_>) {
        line.clear();
        if write_record(line, record, uptime()).is_err() {
            line.push_str(" <formatting error>");
        }
        line.push('\n');
    }

    fn bound_line(line: &mut String) {
        if line.capacity() > MAX_RETAINED_LINE_BYTES {
            line.clear();
            line.shrink_to(MAX_RETAINED_LINE_BYTES);
        }
    }
}

impl Sink for StderrSink {
    fn log(&self, record: &Record<'_>) {
        let buffered = LINE.try_with(|cell| match cell.try_borrow_mut() {
            Ok(mut line) => {
                Self::write_line(&mut line, record);
                true
            }
            Err(_) => false,
        });
        // Re-entrant logging (a field's `Display` logged) or thread teardown:
        // fall back to a temporary buffer.
        if !matches!(buffered, Ok(true)) {
            Self::write_line(&mut String::new(), record);
        }
    }

    fn flush(&self) {
        let _ignored = std::io::stderr().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(record: &Record<'_>, uptime: Duration) -> String {
        let mut out = String::new();
        write_record(&mut out, record, uptime).unwrap();
        out
    }

    #[test]
    fn write_record_renders_level_target_message_and_fields() {
        let width = 1280_u32;
        let mode = Some("locked");
        let fields = [Field::display("width", &width), Field::debug("mode", &mode)];
        let window = 7;
        assert_eq!(
            render(
                &Record::new(
                    Level::Info,
                    "spawn_engine::native",
                    format_args!("window {window} configured"),
                    &fields,
                    Location::caller(),
                ),
                Duration::from_millis(1250)
            ),
            "[   1.250s INFO  spawn_engine::native] window 7 configured width=1280 mode=Some(\"locked\")"
        );
    }

    #[test]
    fn write_record_without_fields_has_no_trailing_space() {
        let record = Record::new(
            Level::Warn,
            "t",
            format_args!("plain"),
            &[],
            Location::caller(),
        );
        assert_eq!(render(&record, Duration::ZERO), "[   0.000s WARN  t] plain");
    }

    #[test]
    fn field_accessors_expose_key_and_value() {
        let value = 3_u8;
        let field = Field::display("count", &value);
        assert_eq!(field.key(), "count");
        assert_eq!(field.value().to_string(), "3");
        assert_eq!(format!("{:?}", Field::debug("s", &"x").value()), "\"x\"");
    }

    #[test]
    fn stderr_line_buffer_is_reused_and_bounded() {
        let long = "x".repeat(MAX_RETAINED_LINE_BYTES * 2);
        let mut line = String::new();
        StderrSink::fill_line(
            &mut line,
            &Record::new(
                Level::Debug,
                "t",
                format_args!("{long}"),
                &[],
                Location::caller(),
            ),
        );
        assert!(line.ends_with("x\n"));
        StderrSink::bound_line(&mut line);
        assert!(line.capacity() <= MAX_RETAINED_LINE_BYTES);

        let short = Record::new(
            Level::Debug,
            "t",
            format_args!("short"),
            &[],
            Location::caller(),
        );
        StderrSink::fill_line(&mut line, &short);
        let capacity = line.capacity();
        StderrSink::fill_line(&mut line, &short);
        StderrSink::bound_line(&mut line);
        assert_eq!(
            line.capacity(),
            capacity,
            "steady state must not reallocate"
        );
    }
}
