#![forbid(unsafe_code)]

use std::collections::HashMap;

use proc_macro2::Span;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Attribute, Expr, ExprCall, ExprClosure, ExprMethodCall, ExprUnsafe, File, ImplItemFn, Item,
    ItemFn, ItemForeignMod, ItemImpl, ItemTrait, ItemUse, Macro, Meta, TraitItemFn, UseTree,
};

use crate::contracts::{RustAnalysisReport, StructuredDiagnostic};

const HINT_UNSAFE: &str = "Remove unsafe code and use the safe Sunrise SDK APIs instead.";
const HINT_UNWRAP: &str =
    "Handle the failure with match/if let or return a Result instead of calling unwrap().";
const HINT_EXPECT: &str =
    "Handle the failure with match/if let or return a Result instead of calling expect().";
const HINT_PANIC: &str =
    "Return an error or log and recover instead of aborting inside lifecycle handlers.";
const HINT_FS: &str =
    "Move filesystem work off the lifecycle path or use the Sunrise persistence API.";
const HINT_SLEEP: &str = "Replace blocking sleep with the Sunrise tick/scheduler API instead of blocking the server thread.";
const HINT_NET: &str =
    "Move network I/O off the lifecycle path or use the Sunrise async/network API.";

pub fn analyze_sources(sources: &[(String, String)]) -> RustAnalysisReport {
    let mut diagnostics = Vec::new();
    let mut files_analyzed = 0;
    let mut unsafe_findings = 0;
    let mut lifecycle_findings = 0;
    let mut blocking_findings = 0;
    let mut saw_lib = false;
    let mut all_libs_forbid = true;

    for (file, content) in sources {
        files_analyzed += 1;
        let parsed = match syn::parse_file(content) {
            Ok(file) => file,
            Err(error) => {
                diagnostics.push(make_diagnostic(
                    "E_PARSE_ERROR",
                    file,
                    line_of(error.span()),
                    format!("failed to parse Rust source: {error}"),
                    "Fix the Rust syntax error before running the AST policy check.",
                ));
                continue;
            }
        };

        if file.ends_with("lib.rs") {
            saw_lib = true;
            if !has_forbid_unsafe_code(&parsed) {
                all_libs_forbid = false;
                unsafe_findings += 1;
                diagnostics.push(make_diagnostic(
                    "E_UNSAFE_FORBID_MISSING",
                    file,
                    1,
                    "missing crate-level #![forbid(unsafe_code)] in lib.rs".to_string(),
                    "Add #![forbid(unsafe_code)] at the top of src/lib.rs.",
                ));
            }
        }

        let aliases = collect_import_aliases(&parsed);
        let mut analyzer = Analyzer::new(file, aliases);
        analyzer.visit_file(&parsed);
        unsafe_findings += analyzer.unsafe_findings;
        lifecycle_findings += analyzer.lifecycle_findings;
        blocking_findings += analyzer.blocking_findings;
        diagnostics.extend(analyzer.diagnostics);
    }

    RustAnalysisReport {
        files_analyzed,
        forbid_unsafe_in_lib: saw_lib && all_libs_forbid,
        unsafe_findings,
        lifecycle_findings,
        blocking_findings,
        diagnostics,
    }
}

fn line_of(span: Span) -> u32 {
    u32::try_from(span.start().line).unwrap_or(u32::MAX)
}

fn make_diagnostic(
    code: &str,
    file: &str,
    line: u32,
    message: String,
    hint: &str,
) -> StructuredDiagnostic {
    StructuredDiagnostic {
        level: "error".to_string(),
        code: Some(code.to_string()),
        file: Some(file.to_string()),
        line: Some(line),
        column: None,
        message,
        hint: Some(hint.to_string()),
    }
}

fn has_forbid_unsafe_code(file: &File) -> bool {
    file.attrs.iter().any(|attr| {
        if !attr.path().is_ident("forbid") {
            return false;
        }
        let mut found = false;
        let _ = attr.parse_nested_meta(|meta| -> syn::Result<()> {
            if meta.path.is_ident("unsafe_code") {
                found = true;
            }
            Ok(())
        });
        found
    })
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        Item::Verbatim(_) => &[],
        _ => &[],
    }
}

fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(attr_is_cfg_test)
}

fn attr_is_cfg_test(attr: &Attribute) -> bool {
    if !attr.path().is_ident("cfg") {
        return false;
    }
    let Meta::List(list) = &attr.meta else {
        return false;
    };
    let Ok(meta) = syn::parse2::<Meta>(list.tokens.clone()) else {
        return false;
    };
    meta_is_test_only(&meta)
}

fn meta_is_test_only(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) => {
            let is_all = list.path.is_ident("all");
            let is_any = list.path.is_ident("any");
            if !is_all && !is_any {
                return false;
            }
            let Ok(metas) =
                Punctuated::<Meta, syn::token::Comma>::parse_terminated.parse2(list.tokens.clone())
            else {
                return false;
            };
            if is_all {
                metas.iter().any(meta_is_test_only)
            } else {
                !metas.is_empty() && metas.iter().all(meta_is_test_only)
            }
        }
        Meta::NameValue(_) => false,
    }
}

fn is_lifecycle_name(name: &str) -> bool {
    name.starts_with("on_")
        || name.starts_with("handle_")
        || name.ends_with("_handler")
        || name.contains("tick")
        || name.contains("enable")
        || name.contains("disable")
        || name.contains("register_commands")
        || name.contains("player_logged_in")
        || name.contains("server_stopping")
}

fn is_register_like(name: &str) -> bool {
    name.starts_with("register_command") || name.starts_with("subscribe")
}

fn path_last_ident(path: &syn::Path) -> Option<String> {
    path.segments
        .last()
        .map(|segment| segment.ident.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportKind {
    Fs,
    Net,
    Thread,
    Sleep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockingKind {
    Fs,
    Net,
    Sleep,
}

fn collect_import_aliases(file: &File) -> HashMap<String, ImportKind> {
    let mut collector = ImportCollector {
        aliases: HashMap::new(),
    };
    collector.visit_file(file);
    collector.aliases
}

struct ImportCollector {
    aliases: HashMap<String, ImportKind>,
}

impl<'ast> Visit<'ast> for ImportCollector {
    fn visit_item(&mut self, i: &'ast Item) {
        if has_cfg_test(item_attrs(i)) {
            return;
        }
        visit::visit_item(self, i);
    }

    fn visit_item_use(&mut self, i: &'ast ItemUse) {
        if has_cfg_test(&i.attrs) {
            return;
        }
        let mut prefix = Vec::new();
        collect_use_tree(&i.tree, &mut prefix, &mut self.aliases);
    }
}

fn collect_use_tree(
    tree: &UseTree,
    prefix: &mut Vec<String>,
    aliases: &mut HashMap<String, ImportKind>,
) {
    match tree {
        UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            collect_use_tree(&path.tree, prefix, aliases);
            prefix.pop();
        }
        UseTree::Name(name) => {
            let mut full = prefix.clone();
            full.push(name.ident.to_string());
            register_import(&full, &name.ident.to_string(), aliases);
        }
        UseTree::Rename(rename) => {
            let mut full = prefix.clone();
            full.push(rename.ident.to_string());
            register_import(&full, &rename.rename.to_string(), aliases);
        }
        UseTree::Glob(_) => {
            if let (Some(last), Some(kind)) = (prefix.last(), import_kind(prefix)) {
                aliases.insert(last.clone(), kind);
            }
        }
        UseTree::Group(group) => {
            for item in &group.items {
                collect_use_tree(item, prefix, aliases);
            }
        }
    }
}

fn register_import(full_path: &[String], alias: &str, aliases: &mut HashMap<String, ImportKind>) {
    if let Some(kind) = import_kind(full_path) {
        aliases.insert(alias.to_string(), kind);
    }
}

fn import_kind(path: &[String]) -> Option<ImportKind> {
    if path.first().map(String::as_str) != Some("std") {
        return None;
    }
    match path.get(1).map(String::as_str)? {
        "fs" => Some(ImportKind::Fs),
        "net" => Some(ImportKind::Net),
        "thread" => match path.get(2).map(String::as_str) {
            Some("sleep") => Some(ImportKind::Sleep),
            None => Some(ImportKind::Thread),
            _ => None,
        },
        _ => None,
    }
}

fn blocking_kind_for_path(
    path: &syn::Path,
    aliases: &HashMap<String, ImportKind>,
) -> Option<BlockingKind> {
    let segments: Vec<String> = path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    let first = segments.first()?.as_str();

    if first == "std" {
        return match segments.get(1).map(String::as_str) {
            Some("fs") => Some(BlockingKind::Fs),
            Some("net") => Some(BlockingKind::Net),
            Some("thread") if segments.get(2).map(String::as_str) == Some("sleep") => {
                Some(BlockingKind::Sleep)
            }
            _ => None,
        };
    }

    if let Some(kind) = aliases.get(first) {
        return match kind {
            ImportKind::Fs => Some(BlockingKind::Fs),
            ImportKind::Net => Some(BlockingKind::Net),
            ImportKind::Sleep => Some(BlockingKind::Sleep),
            ImportKind::Thread => (segments.get(1).map(String::as_str) == Some("sleep"))
                .then_some(BlockingKind::Sleep),
        };
    }

    match first {
        "fs" => Some(BlockingKind::Fs),
        "net" => Some(BlockingKind::Net),
        "thread" if segments.get(1).map(String::as_str) == Some("sleep") => {
            Some(BlockingKind::Sleep)
        }
        _ => None,
    }
}

struct Analyzer<'a> {
    file: &'a str,
    aliases: HashMap<String, ImportKind>,
    diagnostics: Vec<StructuredDiagnostic>,
    unsafe_findings: usize,
    lifecycle_findings: usize,
    blocking_findings: usize,
    lifecycle_depth: usize,
}

impl<'a> Analyzer<'a> {
    fn new(file: &'a str, aliases: HashMap<String, ImportKind>) -> Self {
        Self {
            file,
            aliases,
            diagnostics: Vec::new(),
            unsafe_findings: 0,
            lifecycle_findings: 0,
            blocking_findings: 0,
            lifecycle_depth: 0,
        }
    }

    fn emit(&mut self, code: &str, span: Span, message: String, hint: &str) {
        self.diagnostics.push(make_diagnostic(
            code,
            self.file,
            line_of(span),
            message,
            hint,
        ));
        match code {
            "E_UNSAFE_CODE" => self.unsafe_findings += 1,
            "E_LIFECYCLE_UNWRAP" | "E_LIFECYCLE_EXPECT" | "E_LIFECYCLE_PANIC" => {
                self.lifecycle_findings += 1;
            }
            "E_BLOCKING_FS" | "E_BLOCKING_SLEEP" | "E_BLOCKING_NET" => {
                self.blocking_findings += 1;
            }
            _ => {}
        }
    }

    fn emit_blocking(&mut self, kind: BlockingKind, span: Span) {
        match kind {
            BlockingKind::Fs => self.emit(
                "E_BLOCKING_FS",
                span,
                "blocking filesystem I/O in lifecycle handler".to_string(),
                HINT_FS,
            ),
            BlockingKind::Sleep => self.emit(
                "E_BLOCKING_SLEEP",
                span,
                "blocking thread::sleep call in lifecycle handler".to_string(),
                HINT_SLEEP,
            ),
            BlockingKind::Net => self.emit(
                "E_BLOCKING_NET",
                span,
                "blocking network I/O in lifecycle handler".to_string(),
                HINT_NET,
            ),
        }
    }

    fn visit_lifecycle_closure<'ast>(&mut self, closure: &'ast ExprClosure)
    where
        Analyzer<'a>: Visit<'ast>,
    {
        self.lifecycle_depth += 1;
        visit::visit_expr_closure(self, closure);
        self.lifecycle_depth -= 1;
    }
}

impl<'ast> Visit<'ast> for Analyzer<'_> {
    fn visit_item(&mut self, i: &'ast Item) {
        if has_cfg_test(item_attrs(i)) {
            return;
        }
        visit::visit_item(self, i);
    }

    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        if has_cfg_test(&i.attrs) {
            return;
        }
        if let Some(unsafety) = &i.sig.unsafety {
            self.emit(
                "E_UNSAFE_CODE",
                unsafety.span,
                "unsafe fn is forbidden".to_string(),
                HINT_UNSAFE,
            );
        }
        let lifecycle = is_lifecycle_name(&i.sig.ident.to_string());
        if lifecycle {
            self.lifecycle_depth += 1;
        }
        visit::visit_item_fn(self, i);
        if lifecycle {
            self.lifecycle_depth -= 1;
        }
    }

    fn visit_impl_item_fn(&mut self, i: &'ast ImplItemFn) {
        if has_cfg_test(&i.attrs) {
            return;
        }
        if let Some(unsafety) = &i.sig.unsafety {
            self.emit(
                "E_UNSAFE_CODE",
                unsafety.span,
                "unsafe fn is forbidden".to_string(),
                HINT_UNSAFE,
            );
        }
        let lifecycle = is_lifecycle_name(&i.sig.ident.to_string());
        if lifecycle {
            self.lifecycle_depth += 1;
        }
        visit::visit_impl_item_fn(self, i);
        if lifecycle {
            self.lifecycle_depth -= 1;
        }
    }

    fn visit_trait_item_fn(&mut self, i: &'ast TraitItemFn) {
        if has_cfg_test(&i.attrs) {
            return;
        }
        if let Some(unsafety) = &i.sig.unsafety {
            self.emit(
                "E_UNSAFE_CODE",
                unsafety.span,
                "unsafe fn is forbidden".to_string(),
                HINT_UNSAFE,
            );
        }
        let lifecycle = is_lifecycle_name(&i.sig.ident.to_string());
        if lifecycle {
            self.lifecycle_depth += 1;
        }
        visit::visit_trait_item_fn(self, i);
        if lifecycle {
            self.lifecycle_depth -= 1;
        }
    }

    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        if let Some(unsafety) = &i.unsafety {
            self.emit(
                "E_UNSAFE_CODE",
                unsafety.span,
                "unsafe impl is forbidden".to_string(),
                HINT_UNSAFE,
            );
        }
        visit::visit_item_impl(self, i);
    }

    fn visit_item_trait(&mut self, i: &'ast ItemTrait) {
        if let Some(unsafety) = &i.unsafety {
            self.emit(
                "E_UNSAFE_CODE",
                unsafety.span,
                "unsafe trait is forbidden".to_string(),
                HINT_UNSAFE,
            );
        }
        visit::visit_item_trait(self, i);
    }

    fn visit_item_foreign_mod(&mut self, i: &'ast ItemForeignMod) {
        let span = i
            .unsafety
            .as_ref()
            .map(|token| token.span)
            .unwrap_or_else(|| i.abi.extern_token.span);
        self.emit(
            "E_UNSAFE_CODE",
            span,
            "extern block is forbidden".to_string(),
            HINT_UNSAFE,
        );
        visit::visit_item_foreign_mod(self, i);
    }

    fn visit_expr_unsafe(&mut self, i: &'ast ExprUnsafe) {
        self.emit(
            "E_UNSAFE_CODE",
            i.unsafe_token.span,
            "unsafe block is forbidden".to_string(),
            HINT_UNSAFE,
        );
        visit::visit_expr_unsafe(self, i);
    }

    fn visit_expr_call(&mut self, i: &'ast ExprCall) {
        if self.lifecycle_depth > 0 {
            let kind = match &*i.func {
                Expr::Path(path) => blocking_kind_for_path(&path.path, &self.aliases),
                _ => None,
            };
            if let Some(kind) = kind {
                self.emit_blocking(kind, i.func.span());
            }
        }

        let register_like = match &*i.func {
            Expr::Path(path) => path_last_ident(&path.path)
                .as_deref()
                .is_some_and(is_register_like),
            _ => false,
        };

        if register_like {
            self.visit_expr(&i.func);
            for arg in &i.args {
                if let Expr::Closure(closure) = arg {
                    self.visit_lifecycle_closure(closure);
                } else {
                    self.visit_expr(arg);
                }
            }
        } else {
            visit::visit_expr_call(self, i);
        }
    }

    fn visit_expr_method_call(&mut self, i: &'ast ExprMethodCall) {
        let method = i.method.to_string();
        if self.lifecycle_depth > 0 {
            if method == "unwrap" {
                self.emit(
                    "E_LIFECYCLE_UNWRAP",
                    i.method.span(),
                    "lifecycle handler calls .unwrap()".to_string(),
                    HINT_UNWRAP,
                );
            } else if method == "expect" {
                self.emit(
                    "E_LIFECYCLE_EXPECT",
                    i.method.span(),
                    "lifecycle handler calls .expect()".to_string(),
                    HINT_EXPECT,
                );
            }
        }

        if is_register_like(&method) {
            self.visit_expr(&i.receiver);
            for arg in &i.args {
                if let Expr::Closure(closure) = arg {
                    self.visit_lifecycle_closure(closure);
                } else {
                    self.visit_expr(arg);
                }
            }
        } else {
            visit::visit_expr_method_call(self, i);
        }
    }

    fn visit_macro(&mut self, i: &'ast Macro) {
        if self.lifecycle_depth > 0 {
            if let Some(last) = i.path.segments.last() {
                let name = last.ident.to_string();
                if matches!(
                    name.as_str(),
                    "panic" | "todo" | "unimplemented" | "unreachable"
                ) {
                    self.emit(
                        "E_LIFECYCLE_PANIC",
                        last.ident.span(),
                        format!("lifecycle handler uses {name}!"),
                        HINT_PANIC,
                    );
                }
            }
        }
        visit::visit_macro(self, i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze(files: &[(&str, &str)]) -> RustAnalysisReport {
        let sources: Vec<(String, String)> = files
            .iter()
            .map(|(path, content)| ((*path).to_string(), (*content).to_string()))
            .collect();
        analyze_sources(&sources)
    }

    fn lines_for(report: &RustAnalysisReport, code: &str) -> Vec<u32> {
        report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_deref() == Some(code))
            .filter_map(|diagnostic| diagnostic.line)
            .collect()
    }

    fn assert_diagnostic_shape(report: &RustAnalysisReport) {
        for diagnostic in &report.diagnostics {
            assert_eq!(diagnostic.level, "error");
            assert!(diagnostic.code.is_some());
            assert!(diagnostic.file.is_some());
            assert!(diagnostic.line.is_some());
            assert!(!diagnostic.message.is_empty());
            assert!(
                diagnostic
                    .hint
                    .as_deref()
                    .is_some_and(|hint| !hint.is_empty())
            );
        }
    }

    #[test]
    fn clean_lib_and_lifecycle_handler_passes() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
fn on_enable() {
    let value = Some(1);
    if let Some(value) = value {
        let _ = value;
    }
}
"#,
        )]);

        assert!(report.is_clean());
        assert!(report.forbid_unsafe_in_lib);
        assert_eq!(report.files_analyzed, 1);
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn missing_forbid_unsafe_code_in_lib_is_reported() {
        let report = analyze(&[("src/lib.rs", "pub fn ok() {}\n")]);

        assert!(!report.forbid_unsafe_in_lib);
        assert_eq!(report.unsafe_findings, 1);
        assert_eq!(lines_for(&report, "E_UNSAFE_FORBID_MISSING"), vec![1]);
        assert_diagnostic_shape(&report);
    }

    #[test]
    fn non_lib_file_without_forbid_is_not_flagged() {
        let report = analyze(&[("src/helper.rs", "fn on_enable() {}\n")]);

        assert!(!report.forbid_unsafe_in_lib);
        assert!(report.is_clean());
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn unsafe_constructs_are_reported_with_exact_lines() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
unsafe fn bad() {}
unsafe trait BadTrait {}
unsafe impl BadTrait for Bad {}
extern "C" {
    fn c_call();
}
fn block() {
    unsafe {}
}
"#,
        )]);

        assert_eq!(lines_for(&report, "E_UNSAFE_CODE"), vec![2, 3, 4, 5, 9]);
        assert_eq!(report.unsafe_findings, 5);
        assert_eq!(report.lifecycle_findings, 0);
        assert_eq!(report.blocking_findings, 0);
        assert_diagnostic_shape(&report);
    }

    #[test]
    fn lifecycle_unwrap_expect_and_panic_codes_are_reported() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
fn on_enable() {
    let value = Some(1);
    value.unwrap();
    value.expect("missing");
    panic!("boom");
    todo!();
    unimplemented!();
    unreachable!();
}
"#,
        )]);

        assert_eq!(lines_for(&report, "E_LIFECYCLE_UNWRAP"), vec![4]);
        assert_eq!(lines_for(&report, "E_LIFECYCLE_EXPECT"), vec![5]);
        assert_eq!(lines_for(&report, "E_LIFECYCLE_PANIC"), vec![6, 7, 8, 9]);
        assert_eq!(report.lifecycle_findings, 6);
        assert!(!report.is_clean());
        assert_diagnostic_shape(&report);
    }

    #[test]
    fn lifecycle_name_patterns_are_scanned_and_helpers_are_ignored() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
fn on_disable() { Some(1).unwrap(); }
fn tick_worker() { Some(1).unwrap(); }
fn enable() { Some(1).unwrap(); }
fn disable() { Some(1).unwrap(); }
fn register_commands() { Some(1).unwrap(); }
fn player_logged_in() { Some(1).unwrap(); }
fn server_stopping() { Some(1).unwrap(); }
fn handle_chat() { Some(1).unwrap(); }
fn chat_handler() { Some(1).unwrap(); }
impl Plugin {
    fn on_enable(&mut self) { Some(1).expect("method"); }
}
fn helper() { Some(1).unwrap(); }
"#,
        )]);

        assert_eq!(
            lines_for(&report, "E_LIFECYCLE_UNWRAP"),
            vec![2, 3, 4, 5, 6, 7, 8, 9, 10]
        );
        assert_eq!(lines_for(&report, "E_LIFECYCLE_EXPECT"), vec![12]);
        assert_eq!(report.lifecycle_findings, 10);
        assert_diagnostic_shape(&report);
    }

    #[test]
    fn closures_passed_to_register_command_and_subscribe_are_lifecycle_scopes() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
fn setup() {
    register_command("ping", |ctx| {
        ctx.unwrap();
        panic!("boom");
    });
    event_bus.subscribe(|event| {
        event.expect("event");
        let _ = std::fs::read("state");
    });
}
"#,
        )]);

        assert_eq!(lines_for(&report, "E_LIFECYCLE_UNWRAP"), vec![4]);
        assert_eq!(lines_for(&report, "E_LIFECYCLE_PANIC"), vec![5]);
        assert_eq!(lines_for(&report, "E_LIFECYCLE_EXPECT"), vec![8]);
        assert_eq!(lines_for(&report, "E_BLOCKING_FS"), vec![9]);
        assert_eq!(report.lifecycle_findings, 3);
        assert_eq!(report.blocking_findings, 1);
        assert_diagnostic_shape(&report);
    }

    #[test]
    fn blocking_calls_inside_lifecycle_with_aliases_are_reported() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
use std::fs as filesystem;
use std::net as networking;
use std::thread as worker;

fn on_enable() {
    let _ = filesystem::read_to_string("config");
    worker::sleep(std::time::Duration::from_millis(1));
    let _ = networking::TcpStream::connect("127.0.0.1:1");
    let _ = std::fs::metadata("config");
    let _ = fs::read("config");
    let _ = std::thread::sleep(std::time::Duration::from_millis(1));
    let _ = std::net::TcpListener::bind("127.0.0.1:0");
}

fn helper() {
    let _ = std::fs::metadata("allowed-outside-lifecycle");
}
"#,
        )]);

        assert_eq!(lines_for(&report, "E_BLOCKING_FS"), vec![7, 10, 11]);
        assert_eq!(lines_for(&report, "E_BLOCKING_SLEEP"), vec![8, 12]);
        assert_eq!(lines_for(&report, "E_BLOCKING_NET"), vec![9, 13]);
        assert_eq!(report.blocking_findings, 7);
        assert_eq!(report.lifecycle_findings, 0);
        assert_eq!(report.unsafe_findings, 0);
        assert_diagnostic_shape(&report);
    }

    #[test]
    fn cfg_test_modules_and_items_are_skipped() {
        let report = analyze(&[(
            "src/lib.rs",
            r#"#![forbid(unsafe_code)]
fn on_enable() {}

#[cfg(test)]
mod tests {
    fn helper() {
        let value = Some(1);
        value.unwrap();
    }

    fn on_tick() {
        panic!("test");
        let _ = std::fs::read("x");
    }

    fn raw() {
        unsafe {}
    }

    unsafe fn unsafe_helper() {}
}

#[cfg(test)]
fn also_test_only() {
    todo!();
}
"#,
        )]);

        assert!(report.is_clean());
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn comments_and_strings_are_immune() {
        let report = analyze(&[(
            "src/lib.rs",
            r##"#![forbid(unsafe_code)]
const MESSAGE: &str = "unsafe { panic!(\"x\") } .unwrap() std::fs::read";
fn on_enable() {
    // unsafe { panic!("comment") } let x = y.unwrap();
    let _raw = r#"todo!() unsafe {} std::thread::sleep;"#;
    let _normal = "expect(\"x\") fs::read std::net::TcpStream";
}
"##,
        )]);

        assert!(report.is_clean());
        assert!(report.diagnostics.is_empty());
    }
}
