//! Contract tests exercise the public application API against a real isolated
//! worker. No desktop process, private clipboard or user library is involved.
use andthen_application::script::{Argument, Cancellation, Error, Job, Runner};
use std::{
    collections::HashMap,
    thread,
    time::{Duration, Instant},
};

fn runner() -> Runner {
    Runner::new(env!("CARGO_BIN_EXE_andthen-worker"), true)
}

#[test]
fn typed_arguments_and_unicode_cross_the_same_worker_pipe() {
    let args = HashMap::from([
        (
            "prefix".to_string(),
            Argument::Text("';throw Error(1);// \0海".into()),
        ),
        ("trim".to_string(), Argument::Toggle(true)),
    ]);
    let job = Job {
        code: "return params.prefix + (params.trim === true ? input.trim() : input)",
        text: "  e\u{301}\0🌊  ",
        arguments: &args,
    };
    let result = runner().execute(job, &Cancellation::default()).unwrap();
    assert_eq!(result, "';throw Error(1);// \0海e\u{301}\0🌊");
    let original = Job {
        code: "let params=input; return params+arguments.length",
        text: "x",
        arguments: &HashMap::new(),
    };
    assert_eq!(
        runner()
            .execute(original, &Cancellation::default())
            .unwrap(),
        "x1"
    );
}

#[test]
fn deadline_and_cancellation_terminate_a_running_process() {
    let args = HashMap::new();
    let infinite = || Job {
        code: "while(true) {}",
        text: "",
        arguments: &args,
    };
    let mut quick = runner();
    quick.timeout = Duration::from_millis(125);
    let start = Instant::now();
    assert_eq!(
        quick.execute(infinite(), &Cancellation::default()),
        Err(Error::Timeout)
    );
    let cancel = Cancellation::default();
    thread::scope(|scope| {
        let pending = scope.spawn(|| runner().execute(infinite(), &cancel));
        thread::sleep(Duration::from_millis(80));
        cancel.cancel();
        assert_eq!(pending.join().unwrap(), Err(Error::Stopped));
    });
    assert_eq!(runner().execute(infinite(), &cancel), Err(Error::Stopped));
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn errors_are_localized_in_the_child_and_never_accepted_as_output() {
    let args = HashMap::new();
    let malformed = || Job {
        code: "return json.format(input)",
        text: "{",
        arguments: &args,
    };
    let mut app = runner();
    assert_eq!(
        app.execute(malformed(), &Cancellation::default()),
        Err(Error::Script("Script error · Error: Invalid JSON.".into()))
    );
    app.english = false;
    assert_eq!(
        app.execute(malformed(), &Cancellation::default()),
        Err(Error::Script("脚本异常 · Error: JSON 格式无效。".into()))
    );
}

#[test]
fn maximum_escaped_result_and_request_are_not_truncated() {
    let original = "\0".repeat(4 * 1024 * 1024);
    let job = Job {
        code: "return input",
        text: &original,
        arguments: &HashMap::new(),
    };
    let result = runner().execute(job, &Cancellation::default()).unwrap();
    assert!(result.as_bytes() == original.as_bytes());
}
