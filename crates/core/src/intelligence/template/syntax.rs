//! Keep MiniJinja's version-specific syntax tree behind this validator.
//! A formatter is called even for captured output. Only allow constructs
//! whose printed fields become part of the final prompt.
use super::{ActionParameter, Diagnostic, FIELDS};
use minijinja::{
    machinery::{
        ast::{BinOpKind, Expr, Stmt, UnaryOpKind},
        parse, tokenize,
    },
    syntax::SyntaxConfig,
};
use std::collections::HashSet;

pub(super) fn config() -> SyntaxConfig {
    SyntaxConfig::builder()
        .keep_trailing_newline(true)
        .build()
        .unwrap()
}

fn error(code: &'static str) -> Diagnostic {
    (code, String::new())
}

fn unknown(name: &str) -> Diagnostic {
    if name.len() > 48 {
        error("invalid")
    } else {
        ("unknown", name.into())
    }
}

/// Track mutually exclusive image slots separately from sequential ones.
#[derive(Clone, Copy, Default)]
struct Images {
    possible: bool,
    required: bool,
}

pub(super) struct Definition {
    pub references: HashSet<String>,
    pub requires_image: bool,
    pub conditions: HashSet<String>,
}

pub(super) fn validate(
    body: &str,
    fields: Option<&[ActionParameter]>,
) -> Result<Definition, Diagnostic> {
    // Limit the syntax tree before parsing, including long chains of elif
    // branches and operators that do not count as nested MiniJinja blocks.
    if body.len() > 64 * 1024
        || tokenize(body, false, config())
            .take_while(Result::is_ok)
            .nth(1024)
            .is_some()
    {
        return Err(error("invalid"));
    }
    if let Some(fields) = fields {
        ActionParameter::validate(fields).map_err(|_| error("parameter"))?;
    }
    let Stmt::Template(root) = parse(body, "prompt", config()).map_err(|_| error("braces"))? else {
        return Err(error("invalid"));
    };
    let mut definition = Definition {
        references: HashSet::new(),
        requires_image: false,
        conditions: HashSet::new(),
    };
    definition.requires_image = definition.statements(&root.children)?.required;
    if definition.references.is_empty() {
        return Err(error("empty"));
    }
    if let Some(fields) = fields {
        for name in &definition.references {
            if let Some(key) = name.strip_prefix("param.")
                && !fields.iter().any(|f| f.key == key)
            {
                return Err(unknown(name));
            }
        }
    }
    Ok(definition)
}

impl Definition {
    fn statements(&mut self, statements: &[Stmt<'_>]) -> Result<Images, Diagnostic> {
        let mut total = Images::default();
        let mut printed = false;
        for stmt in statements {
            let images = match stmt {
                Stmt::EmitRaw(raw) => {
                    if raw.raw.contains("}}") || (printed && raw.raw.starts_with('}')) {
                        return Err(error("braces"));
                    }
                    Images::default()
                }
                Stmt::EmitExpr(expr) => self.output(&expr.expr)?,
                Stmt::IfCond(branch) => {
                    self.condition(&branch.expr)?;
                    let yes = self.statements(&branch.true_body)?;
                    let no = self.statements(&branch.false_body)?;
                    Images {
                        possible: yes.possible || no.possible,
                        required: yes.required && no.required,
                    }
                }
                _ => return Err(error("invalid")),
            };
            printed = matches!(stmt, Stmt::EmitExpr(_));
            if total.possible && images.possible {
                return Err(error("images"));
            }
            total.possible |= images.possible;
            total.required |= images.required;
        }
        Ok(total)
    }

    fn parameter(&mut self, expr: &Expr<'_>) -> Result<(), Diagnostic> {
        if let Expr::GetAttr(attr) = expr
            && matches!(&attr.expr, Expr::Var(v) if v.id == "param")
        {
            self.references.insert(format!("param.{}", attr.name));
            Ok(())
        } else {
            Err(error("invalid"))
        }
    }

    fn output(&mut self, expr: &Expr<'_>) -> Result<Images, Diagnostic> {
        match expr {
            Expr::Var(v) if FIELDS.contains(&v.id) => {
                self.references.insert(v.id.into());
                let image = v.id == "image";
                Ok(Images {
                    possible: image,
                    required: image,
                })
            }
            Expr::Var(v) => Err(unknown(v.id)),
            Expr::GetAttr(_) => {
                self.parameter(expr)?;
                Ok(Images::default())
            }
            Expr::BinOp(b) if matches!(b.op, BinOpKind::ScOr) => self.fallback(expr, true),
            _ => Err(error("invalid")),
        }
    }

    // A chain chooses exactly one result. Only the last alternative may be
    // a literal, and no choice can evaluate a device or a helper function.
    fn fallback(&mut self, expr: &Expr<'_>, last: bool) -> Result<Images, Diagnostic> {
        match expr {
            Expr::BinOp(b) if matches!(b.op, BinOpKind::ScOr) => {
                let first = self.fallback(&b.left, false)?;
                let second = self.fallback(&b.right, last)?;
                Ok(Images {
                    possible: first.possible || second.possible,
                    required: first.required && second.required,
                })
            }
            Expr::Const(c) if last && c.value.as_str().is_some() => Ok(Images::default()),
            _ => {
                let image = self.input(expr)?;
                Ok(Images {
                    possible: image,
                    required: image,
                })
            }
        }
    }

    // Only these inputs can influence branching. Return whether the value
    // occupies an attachment slot if printed.
    fn input(&mut self, expr: &Expr<'_>) -> Result<bool, Diagnostic> {
        match expr {
            Expr::Var(v) if matches!(v.id, "text" | "image" | "ocr") => {
                self.references.insert(v.id.into());
                Ok(v.id == "image")
            }
            Expr::Var(v) if !FIELDS.contains(&v.id) => Err(unknown(v.id)),
            _ => Err(error("invalid")),
        }
    }

    fn condition(&mut self, expr: &Expr<'_>) -> Result<(), Diagnostic> {
        match expr {
            Expr::Var(_) => self.input(expr).map(|_| ()),
            Expr::UnaryOp(op) if matches!(op.op, UnaryOpKind::Not) => self.condition(&op.expr),
            Expr::BinOp(b) if matches!(b.op, BinOpKind::ScAnd | BinOpKind::ScOr) => {
                self.condition(&b.left)?;
                self.condition(&b.right)
            }
            Expr::BinOp(c)
                if matches!(c.op, BinOpKind::Eq | BinOpKind::Ne)
                    && matches!(&c.right, Expr::Const(s) if s.value.as_str().is_some()) =>
            {
                self.parameter(&c.left)?;
                if let Expr::GetAttr(attr) = &c.left {
                    self.conditions.insert(attr.name.into());
                }
                Ok(())
            }
            _ => Err(error("invalid")),
        }
    }
}
