//! Check calls that would bypass the application. Real window tests exercise
//! routing, including two actions with the same label and different results.
use std::{fs, path::Path};
use syn::visit::{self, Visit};

#[derive(Default)]
struct Calls {
    violations: Vec<String>,
    processor: bool,
}

impl<'ast> Visit<'ast> for Calls {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let name = call.method.to_string();
        if matches!(
            name.as_str(),
            "publish_content"
                | "authorize_batch"
                | "commit_fact"
                | "begin_delivery"
                | "retry_delivery"
                | "execute_builtin"
                | "execute_script"
        ) || self.processor && matches!(name.as_str(), "publish" | "settle")
        {
            self.violations.push(name);
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = &*call.func {
            let mut parts = path.path.segments.iter().rev();
            if let (Some(method), Some(owner)) = (parts.next(), parts.next()) {
                let call = format!("{}::{}", owner.ident, method.ident);
                if matches!(
                    call.as_str(),
                    "Runner::new"
                        | "Authority::issue"
                        | "ContentRef::new"
                        | "Selection::new"
                        | "Selection::bound"
                ) {
                    self.violations.push(call);
                }
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
        if !self.processor
            && expr
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "Capabilities")
        {
            self.violations.push("Capabilities".into());
        }
        visit::visit_expr_struct(self, expr);
    }
}

fn inspect(path: &Path, processor: bool) {
    let source = fs::read_to_string(path).unwrap();
    let tree = syn::parse_file(&source).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut calls = Calls {
        processor,
        ..Default::default()
    };
    calls.visit_file(&tree);
    assert!(
        calls.violations.is_empty(),
        "{} bypasses application: {:?}",
        path.display(),
        calls.violations
    );
}

fn inspect_desktop(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if matches!(
            path.file_stem().and_then(|s| s.to_str()),
            Some("probe" | "tests")
        ) {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            inspect_desktop(&path);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            inspect(&path, false);
        }
    }
}

#[test]
fn desktop_does_not_fabricate_inputs_or_execute_operations_directly() {
    inspect_desktop(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}

#[test]
fn transforms_cannot_commit_content_or_dispatch_side_effects() {
    let operations = Path::new(env!("CARGO_MANIFEST_DIR")).join("../application/src/operations");
    inspect(&operations.join("processors.rs"), true);
    inspect(&operations.join("catalog/builtins.rs"), true);
}
