#![deny(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[derive(Default)]
struct UnsafeVisitor {
    findings: Vec<String>,
}

impl UnsafeVisitor {
    fn record(&mut self, what: &str, span: proc_macro2::Span) {
        self.findings
            .push(format!("{what} at line {}", span.start().line));
    }
}

impl<'ast> Visit<'ast> for UnsafeVisitor {
    fn visit_expr_unsafe(&mut self, node: &'ast syn::ExprUnsafe) {
        self.record("unsafe block", node.unsafe_token.span);
        visit::visit_expr_unsafe(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if let Some(unsafety) = &node.sig.unsafety {
            self.record("unsafe fn", unsafety.span);
        }
        visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if let Some(unsafety) = &node.sig.unsafety {
            self.record("unsafe method", unsafety.span);
        }
        visit::visit_impl_item_fn(self, node);
    }

    fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
        if let Some(unsafety) = &node.sig.unsafety {
            self.record("unsafe trait method", unsafety.span);
        }
        visit::visit_trait_item_fn(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast syn::ItemTrait) {
        if let Some(unsafety) = &node.unsafety {
            self.record("unsafe trait", unsafety.span);
        }
        visit::visit_item_trait(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast syn::ItemImpl) {
        if let Some(unsafety) = &node.unsafety {
            self.record("unsafe impl", unsafety.span);
        }
        visit::visit_item_impl(self, node);
    }

    fn visit_item_foreign_mod(&mut self, node: &'ast syn::ItemForeignMod) {
        if let Some(unsafety) = &node.unsafety {
            self.record("unsafe extern block", unsafety.span);
        }
        visit::visit_item_foreign_mod(self, node);
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if !attr.path().is_ident("allow") {
            return;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("unsafe_code") {
                self.record("#[allow(unsafe_code)]", meta.path.span());
            }
            Ok(())
        });
    }
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|err| {
        panic!("failed to read directory {}: {err}", dir.display());
    });
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if path.file_name().and_then(|name| name.to_str()) == Some("target") {
                continue;
            }
            collect_rust_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn zero_unsafe_across_bridge_cli_and_templates() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repository root");
    let mut files = Vec::new();
    for relative in [
        "src",
        "tests",
        "templates",
        "crates/sunrise-plugin-cli/src",
        "crates/sunrise-plugin-cli/tests",
    ] {
        let dir = root.join(relative);
        if dir.is_dir() {
            collect_rust_files(&dir, &mut files);
        }
    }
    assert!(
        files.len() > 10,
        "expected to scan the repository Rust sources"
    );
    let mut failures = Vec::new();
    for path in &files {
        let source = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let parsed = syn::parse_file(&source)
            .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()));
        let mut visitor = UnsafeVisitor::default();
        visitor.visit_file(&parsed);
        for finding in visitor.findings {
            failures.push(format!(
                "{}: {finding}",
                path.strip_prefix(&root).unwrap_or(path).display()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "unsafe code or #[allow(unsafe_code)] found:\n{}",
        failures.join("\n")
    );
}

#[test]
fn bridge_hooks_impl_is_at_crate_root() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lib = fs::read_to_string(root.join("src/lib.rs")).expect("read src/lib.rs");
    assert!(lib.contains("#![deny(unsafe_code)]"));
    assert!(lib.contains("#[mod_api::sunrise_mod]\nimpl Hooks for BridgeMod"));
    assert!(!root.join("src/hooks.rs").exists());
}

#[test]
fn native_mod_manifest_pins_and_forbidden_sections_match_2e72a24a() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = fs::read_to_string(root.join("sunrise-mod.toml")).expect("root manifest");
    assert!(manifest.contains("version = \"0.9.3\""));
    assert!(manifest.contains("sunrise = \"2e72a24a7af396ec5b283b727dcf5942c5398c6c\""));
    let root_cargo = fs::read_to_string(root.join("Cargo.toml")).expect("root Cargo.toml");
    assert!(root_cargo.contains("version = \"0.9.3\""));
    assert!(!root_cargo.contains("[workspace]"));
    let cli_cargo =
        fs::read_to_string(root.join("crates/sunrise-plugin-cli/Cargo.toml")).expect("CLI Cargo");
    assert!(cli_cargo.contains("version = \"0.9.3\""));
    let platform =
        fs::read_to_string(root.join("crates/sunrise-plugin-cli/src/contracts/platform.rs"))
            .expect("platform contracts");
    assert!(platform.contains("CLI_VERSION: &str = \"0.9.3\""));
    assert!(
        platform.contains("NATIVE_SUNRISE: &str = \"2e72a24a7af396ec5b283b727dcf5942c5398c6c\"")
    );
    let template_cargo = fs::read_to_string(root.join("templates/plugin-starter/Cargo.toml"))
        .expect("template Cargo");
    assert!(!template_cargo.contains("[workspace]"));
    assert!(!template_cargo.contains("[patch"));
    let template_manifest =
        fs::read_to_string(root.join("templates/plugin-starter/sunrise-mod.toml"))
            .expect("template manifest");
    assert!(template_manifest.contains("sunrise = \"2e72a24a7af396ec5b283b727dcf5942c5398c6c\""));
}
