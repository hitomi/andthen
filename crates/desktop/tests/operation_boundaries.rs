//! Structural regression guards complement the runtime-key test and the
//! frozen extension diff. Rendering a label is fine. Routing by it is not.
use std::{fs, path::Path};

use std::collections::HashSet;
use syn::visit::{self, Visit};

#[derive(Default)]
struct Routes {
    aliases: HashSet<String>,
    dispatched: bool,
}
impl Routes {
    fn key(&self, e: &syn::Expr) -> bool {
        use syn::Expr::*;
        match e {
            Reference(v) => self.key(&v.expr),
            Paren(v) => self.key(&v.expr),
            Unary(v) => self.key(&v.expr),
            Path(v) => v
                .path
                .get_ident()
                .is_some_and(|i| self.aliases.contains(&i.to_string())),
            Field(v) => {
                matches!(&v.member,syn::Member::Named(i) if i=="offer") || self.key(&v.base)
            }
            MethodCall(v) => {
                v.method == "key"
                    || v.method == "label" && v.args.len() <= 1
                    || self.key(&v.receiver)
            }
            _ => false,
        }
    }
}
impl<'ast> Visit<'ast> for Routes {
    fn visit_local(&mut self, v: &'ast syn::Local) {
        if let (syn::Pat::Ident(binding), Some(init)) = (&v.pat, &v.init)
            && self.key(&init.expr)
        {
            self.aliases.insert(binding.ident.to_string());
        }
        visit::visit_local(self, v);
    }
    fn visit_expr_match(&mut self, v: &'ast syn::ExprMatch) {
        self.dispatched |= self.key(&v.expr);
        visit::visit_expr_match(self, v);
    }
    fn visit_expr_binary(&mut self, v: &'ast syn::ExprBinary) {
        if matches!(v.op, syn::BinOp::Eq(_) | syn::BinOp::Ne(_)) {
            self.dispatched |= self.key(&v.left) || self.key(&v.right);
        }
        visit::visit_expr_binary(self, v);
    }
}

fn violations(relative: &Path, source: &str) -> Vec<&'static str> {
    let compact: String = source.split_whitespace().collect();
    let mut failures = Vec::new();
    let has = |keys: &[&str]| keys.iter().any(|key| compact.contains(key));
    if relative.ends_with("operations/processors.rs")
        || relative.ends_with("operations/catalog/builtins.rs")
    {
        if has(&[
            ".publish_content(",
            ".publish(",
            ".settle(",
            "Completion::",
            "State::",
            "Submission::",
            "Run::",
            ".commit_fact(",
            ".authorize_batch(",
            ".begin_delivery(",
        ]) {
            failures.push("processor settlement");
        }
        return failures;
    }
    if has(&[
        "OperationId::Native",
        "removeEmptyLines",
        "splitLines",
        "去除空行",
        "按行拆分",
        "Removeblanklines",
        "Splitintolines",
    ]) {
        failures.push("native dispatch");
    }
    if relative.starts_with("desktop/src") {
        if compact
            .split("feature=\"operation-probe\"")
            .skip(1)
            .any(|rest| {
                let stmt = rest.split(';').next().unwrap_or_default();
                [
                    ".invoke(",
                    ".resume(",
                    ".publish(",
                    ".dispatch(",
                    ".execute(",
                    ".register_transform(",
                    ".bind(",
                ]
                .iter()
                .any(|s| stmt.contains(s))
            })
        {
            failures.push("test dispatch");
        }
        if has(&[
            "Runner::new(",
            ".execute_builtin(",
            ".test_job(",
            ".execute_script(",
            ".into_compute(",
            ".is_compute(",
            ".begin_delivery(",
            ".retry_delivery(",
        ]) {
            failures.push("direct execution");
        }
        if has(&[
            "ContentRef::new(",
            "Revision::",
            "andthen_application::content::Selection::",
            "Authority::issue(",
            ".publish_content(",
            ".authorize_batch(",
            ".commit_fact(",
        ]) {
            failures.push("bypassing source or publication");
        }
    }
    if relative.starts_with("desktop/src/operations")
        || [
            "desktop/src/operations.rs",
            "desktop/src/library/processing.rs",
            "desktop/src/library/strip.rs",
            "desktop/src/quick/actions.rs",
        ]
        .iter()
        .any(|file| relative == Path::new(file))
    {
        let mut routes = Routes::default();
        routes.visit_file(
            &syn::parse_file(source)
                .or_else(|_| syn::parse_file(&format!("fn sample(){{{source};}}")))
                .unwrap(),
        );
        if routes.dispatched
            || has(&[
                "OperationId::",
                "Builtin::",
                "Delivery::",
                ".offer.id==",
                ".offer.id!=",
                ".offer.id.key()==",
                ".offer.id.key()!=",
                "matchchoice.offer.id",
                ".offer.name==",
                ".offer.name!=",
                ".offer.label==",
                "matchchoice.offer.name",
                "matchchoice.offer.label",
                "matchchoice.offer.id.key()",
                "matchdefinition.key()",
                "matchkey.as_str()",
            ])
        {
            failures.push("window dispatch");
        }
        if has(&[
            "state:State,",
            "state:andthen_application::workspace::tasks::State,",
            "Option<andthen_application::workspace::tasks::State>",
            "Option<State>",
            "snapshot:andthen_application::workspace::tasks::Snapshot",
            "HashMap<ExecutionId,State>",
            "RefCell<State>",
            "Mutex<State>",
            "Cell<State>",
            ".state=State::",
        ]) {
            failures.push("duplicate execution state");
        }
    }
    failures
}

fn inspect(root: &Path, folder: &Path, errors: &mut Vec<String>) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            inspect(root, &path, errors);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let relative = path.strip_prefix(root).unwrap();
            // Test drivers identify the actual controls by their operation keys.
            if relative == Path::new("desktop/src/operations/probe.rs")
                || relative.starts_with("desktop/src/operations/probe")
            {
                continue;
            }
            for error in violations(relative, &fs::read_to_string(&path).unwrap()) {
                errors.push(format!("{} {error}", relative.display()));
            }
        }
    }
}

#[test]
fn rejects_per_window_routes_and_forged_or_duplicate_work() {
    let path = Path::new("desktop/src/operations/form.rs");
    for (sample, expected) in [
        (
            "let random=choice.offer.id.key(); let other=random; if other==wanted {}",
            "window dispatch",
        ),
        (
            "let display=choice.label(en); match display.as_str(){a=>run(a)}",
            "window dispatch",
        ),
        (
            r#"#[cfg(feature="operation-probe")] { app.tasks.invoke(x) }"#,
            "test dispatch",
        ),
        ("OperationId :: Native(id)", "native dispatch"),
        (
            "if choice.offer.id.key() == runtime_label {}",
            "window dispatch",
        ),
        (
            "match choice.offer.name { name => launch(name) }",
            "window dispatch",
        ),
        ("let job = Runner::new(worker)", "direct execution"),
        (
            "ContentRef :: new(record, version)",
            "bypassing source or publication",
        ),
        (
            "db.publish_content(&publication, check)",
            "bypassing source or publication",
        ),
        (
            "struct Panel { state: andthen_application::workspace::tasks::State, }",
            "duplicate execution state",
        ),
    ] {
        assert!(violations(path, sample).contains(&expected), "{sample}");
    }
    assert!(
        violations(
            Path::new("application/src/operations/processors.rs"),
            "sink.settle(ready)"
        )
        .contains(&"processor settlement")
    );
    assert!(
        violations(
            path,
            "let button = choice.offer.id.key(); watch.subscription.snapshot()"
        )
        .is_empty()
    );
}

#[test]
fn desktop_and_storage_respect_pipeline_ownership() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut errors = Vec::new();
    for file in ["processors.rs", "catalog/builtins.rs"] {
        let path = Path::new("application/src/operations").join(file);
        for error in violations(&path, &fs::read_to_string(root.join(&path)).unwrap()) {
            errors.push(format!("{} {error}", path.display()));
        }
    }
    for folder in ["desktop/src", "storage/src"] {
        inspect(root, &root.join(folder), &mut errors);
    }
    assert!(
        errors.is_empty(),
        "Unexpected pipeline dependencies {errors:?}"
    );
}
