//! Process-wide logging facade behavior: sink installation, level filtering,
//! lazy argument evaluation, targets, fields and call-site locations.
//!
//! One test function, because the sink and the runtime level are global to the
//! test process.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use spawn_profiler::{Level, ProfilerErrorKind, Record, Sink, StderrSink};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Captured {
    level: Level,
    target: String,
    message: String,
    fields: Vec<(String, String)>,
    file: String,
    line: u32,
}

struct CaptureSink(Arc<Mutex<Vec<Captured>>>);

impl Sink for CaptureSink {
    fn log(&self, record: &Record<'_>) {
        let captured = Captured {
            level: record.level(),
            target: record.target().to_owned(),
            message: record.message().to_string(),
            fields: record
                .fields()
                .iter()
                .map(|field| (field.key().to_owned(), field.value().to_string()))
                .collect(),
            file: record.location().file().to_owned(),
            line: record.location().line(),
        };
        if let Ok(mut records) = self.0.lock() {
            records.push(captured);
        }
    }
}

fn take(records: &Mutex<Vec<Captured>>) -> Vec<Captured> {
    records
        .lock()
        .map(|mut guard| std::mem::take(&mut *guard))
        .unwrap_or_default()
}

#[test]
fn facade_routes_filters_and_locates_records() {
    let records = Arc::new(Mutex::new(Vec::new()));
    spawn_profiler::set_sink(Box::new(CaptureSink(Arc::clone(&records)))).unwrap();

    let second = spawn_profiler::set_sink(Box::new(StderrSink)).unwrap_err();
    assert_eq!(second.kind(), ProfilerErrorKind::SinkAlreadyInstalled);
    assert_eq!(second.code(), "PROF-0001");

    // Default runtime level is `Info`.
    assert_eq!(spawn_profiler::max_level(), Level::Info);

    let evaluated = AtomicUsize::new(0);
    let count = || evaluated.fetch_add(1, Ordering::Relaxed);

    let line = line!() + 1;
    spawn_profiler::info!("window {} configured", 7; width = 1280, grab = ?Some("locked"));
    spawn_profiler::warn!(target: "custom-target", "plain warning");
    spawn_profiler::debug!("filtered out {}", count(); n = count());
    spawn_profiler::trace!("filtered out");

    let got = take(&records);
    assert_eq!(got.len(), 2, "debug and trace are below the runtime level");
    assert_eq!(
        evaluated.load(Ordering::Relaxed),
        0,
        "filtered arguments are never evaluated"
    );

    assert_eq!(got[0].level, Level::Info);
    assert_eq!(got[0].target, module_path!());
    assert_eq!(got[0].message, "window 7 configured");
    assert_eq!(
        got[0].fields,
        [
            ("width".to_owned(), "1280".to_owned()),
            ("grab".to_owned(), "Some(\"locked\")".to_owned()),
        ]
    );
    assert_eq!(got[0].file, file!(), "location is the macro call site");
    assert_eq!(got[0].line, line);

    assert_eq!(got[1].level, Level::Warn);
    assert_eq!(got[1].target, "custom-target");
    assert!(got[1].fields.is_empty());

    // Raising the runtime level lets debug through (in builds that compile it in).
    spawn_profiler::set_max_level(Level::Trace);
    spawn_profiler::debug!("now visible {}", count());
    spawn_profiler::log!(Level::Trace, "explicit level");
    let got = take(&records);
    if cfg!(debug_assertions) {
        assert_eq!(spawn_profiler::max_level(), Level::Trace);
        assert_eq!(got.len(), 2);
        assert_eq!(evaluated.load(Ordering::Relaxed), 1);
    } else {
        assert_eq!(
            spawn_profiler::max_level(),
            Level::Info,
            "capped by STATIC_MAX_LEVEL"
        );
        assert!(got.is_empty());
    }

    // Lowering it to `Error` silences warnings.
    spawn_profiler::set_max_level(Level::Error);
    spawn_profiler::warn!("hidden");
    spawn_profiler::error!("shown"; code = "PROF-0000");
    let got = take(&records);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].level, Level::Error);
    assert_eq!(got[0].fields, [("code".to_owned(), "PROF-0000".to_owned())]);
}
