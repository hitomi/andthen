//! Structural regression guards complement the runtime-key test and the
//! frozen extension diff. Rendering a label is fine. Routing by it is not.
use std::{fs, path::Path};

use std::collections::HashSet;
use syn::visit::{self, Visit};

#[derive(Default)]
struct Routes {
    aliases: HashSet<String>,
    dispatched: bool,
    specialized: bool,
    fabricated_capabilities: bool,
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
                if let syn::Member::Named(name) = &v.member
                    && name == "offer"
                {
                    return !self.specialized;
                }
                let offer = matches!(v.base.as_ref(),Field(base) if matches!(&base.member,syn::Member::Named(i) if i=="offer"));
                (offer && matches!(&v.member,syn::Member::Named(i) if i=="label"||i=="name"))
                    || self.key(&v.base)
            }
            MethodCall(v) => {
                let operation = matches!(v.receiver.as_ref(),Field(base) if matches!(&base.member,syn::Member::Named(i) if i=="id") &&
                    matches!(base.base.as_ref(),Field(offer) if matches!(&offer.member,syn::Member::Named(i) if i=="offer")))
                    || matches!(v.receiver.as_ref(),Path(v) if v.path.is_ident("choice")||v.path.is_ident("definition")||v.path.is_ident("operation"));
                ((!self.specialized || operation)
                    && (v.method == "key" || v.method == "label" && v.args.len() <= 1))
                    || self.key(&v.receiver)
            }
            _ => false,
        }
    }
}
impl<'ast> Visit<'ast> for Routes {
    fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
        self.fabricated_capabilities |= expr
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "Capabilities");
        visit::visit_expr_struct(self, expr);
    }
    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        let previous = std::mem::take(&mut self.aliases);
        visit::visit_item_fn(self, function);
        self.aliases = previous;
    }
    fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
        let previous = std::mem::take(&mut self.aliases);
        visit::visit_impl_item_fn(self, function);
        self.aliases = previous;
    }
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
    let app = relative.starts_with("application/src");
    let desktop = relative.starts_with("desktop/src");
    let scene = |name: &str| {
        relative.starts_with(Path::new("application/src").join(name))
            || relative == Path::new("application/src").join(name).with_extension("rs")
    };
    let caller = [
        "editor/menu",
        "editor/pad",
        "ai/selection",
        "ai/actions",
        "pages/delivery",
        "input/incoming",
        "input/bubbles",
        "input/archive/frame",
        "input/archive/quick",
        "capture/recognition",
        "workspace/activation",
        "delivery",
    ]
    .into_iter()
    .any(scene);
    if app
        && !caller
        && !relative.ends_with("operations/processors.rs")
        && !relative.ends_with("operations/catalog/builtins.rs")
    {
        return if source.contains("PendingKind") {
            vec!["central retry switch"]
        } else {
            vec![]
        };
    }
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
    if desktop || caller {
        if has(&[
            "template_menu(",
            "template_usage(",
            "template_allowed(",
            "intelligence::expand(",
            "pin_result(",
            "PendingKind",
        ]) {
            failures.push("parallel policy");
        }
        if (desktop || !scene("delivery"))
            && has(&[
                ".begin_delivery(",
                "Authority::issue(",
                ".submit_operation(",
                ".publish_content(",
                "Selection::new(",
                "Selection::bound(",
                ".execute_builtin(",
            ])
        {
            failures.push("unauthorized assembly");
        }
        if relative.ends_with("windows/commands.rs")
            && has(&[
                "System.read(seq,ContentKind::Png",
                "System.read(seq,ContentKind::Image",
                "managed::image(",
            ])
        {
            failures.push("raw hotkey material");
        }
        if has(&[
            ".offer.",
            "Capabilities{",
            "choice.label(",
            "operation.key(",
            "definition.key(",
        ]) {
            let mut routes = Routes {
                specialized: true,
                ..Default::default()
            };
            routes.visit_file(
                &syn::parse_file(source)
                    .or_else(|_| syn::parse_file(&format!("fn sample(){{{source};}}")))
                    .unwrap(),
            );
            if routes.fabricated_capabilities {
                failures.push("fabricated capabilities")
            }
            if routes.dispatched {
                failures.push("specialized dispatch")
            }
        }
        if has(&[
            "state:andthen_application::workspace::tasks::State,",
            "HashMap<ExecutionId,State>",
            "Option<andthen_application::workspace::tasks::State>",
        ]) {
            failures.push("duplicate execution state");
        }
    }
    if desktop {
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
            if relative.starts_with("application/src")
                && (relative.file_name().is_some_and(|n| n == "tests.rs")
                    || relative.iter().any(|d| d == "tests"))
                || relative == Path::new("desktop/src/operations/probe.rs")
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
    for folder in ["desktop/src", "storage/src", "application/src"] {
        inspect(root, &root.join(folder), &mut errors);
    }
    assert!(
        errors.is_empty(),
        "Unexpected pipeline dependencies {errors:?}"
    );
}

#[test]
fn dedicated_surfaces_render_labels_and_forward_typed_choices_without_branching_on_keys() {
    for file in [
        "desktop/src/library/chat.rs",
        "desktop/src/conversation.rs",
        "desktop/src/assistant/pad.rs",
        "desktop/src/recognition/active.rs",
        "application/src/editor/menu/projection.rs",
        "application/src/ai/selection.rs",
        "application/src/pages/delivery/text.rs",
        "application/src/input/incoming.rs",
        "application/src/delivery/clipboard.rs",
    ] {
        let path = Path::new(file);
        for sample in [
            "let id=entry.offer.id.key(); let alias=id;match alias.as_str(){_=>dispatch()}",
            "let text=choice.label(en); if text==name {launch()}",
            "if choice.offer.name==name {invoke()}",
            "pin_result(raw)",
            "template_menu(template)",
        ] {
            assert!(!violations(path, sample).is_empty(), "{file} {sample}");
        }
        assert!(violations(path,"let title=choice.label(en);show(title);if choice.offer.id==requested {accept(choice)}").is_empty());
    }
    let hotkeys = Path::new("desktop/src/platform/windows/commands.rs");
    for sample in [
        "Selection::new(v)",
        "Capabilities { ai:true }",
        "System.read(seq,ContentKind::Png)",
        "x.begin_delivery(job)",
    ] {
        assert!(!violations(hotkeys, sample).is_empty(), "{sample}");
    }
    assert!(violations(hotkeys, "match key { Key::Escape=>close(),_=>return }").is_empty());
    assert!(
        !violations(
            Path::new("application/src/workspace/tasks/runtime.rs"),
            "enum PendingKind { Pin, History }"
        )
        .is_empty()
    );
}
