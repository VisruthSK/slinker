use super::BuildContextError;
use super::relocated::RelocatedCode;
use crate::ir::{
    BindingId, BindingName, CodeForm, CodeId, ExternalBindingAccess, GenericHome, ImportSlotIr,
    LinkBindingState, Namespace, NamespaceActivationIr, PackageId, PayloadBundleIr,
    PayloadDependency, ProgramIr, RegisteredNamespace, RemovedImportIr, S3RegistrationId,
};

use std::collections::{BTreeMap, BTreeSet};

pub(super) const RUNTIME_FILE: &str = "00-slinker-runtime.R";
const GENERATED_RUNTIME: &str = include_str!("runtime.R");
use crate::ir::{ROOT_ON_LOAD_BINDING, ROOT_RUNTIME_BINDING};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RExpr(String);

impl RExpr {
    pub(super) fn new(source: String) -> Self {
        Self(source)
    }

    pub(super) fn into_source(self) -> String {
        self.0
    }
}

impl From<&str> for RExpr {
    fn from(source: &str) -> Self {
        Self(source.to_owned())
    }
}

impl std::fmt::Display for RExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn comma_separated<T: std::fmt::Display>(items: impl IntoIterator<Item = T>) -> String {
    items
        .into_iter()
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

macro_rules! emit {
    ($out:expr, $($argument:tt)*) => {{
        $out.push_str(&format!($($argument)*));
        $out.push('\n');
    }};
}

pub(super) fn generate_r_source(
    program: &ProgramIr,
    code: &RelocatedCode,
) -> Result<BTreeMap<String, String>, BuildContextError> {
    let mut out = String::new();
    out.push_str(&format!("{ROOT_RUNTIME_BINDING} <- base::new.env(parent = base::baseenv())\nbase::local(envir = {ROOT_RUNTIME_BINDING}, {{\n"));
    out.push_str(GENERATED_RUNTIME);
    emit!(
        out,
        ".slinker_target <- c(version = {}, platform = {}, arch = {})",
        r_string(&program.target().r_version),
        r_string(&program.target().platform),
        r_string(&program.target().arch)
    );
    emit!(
        out,
        ".slinker_root_package <- {}",
        r_string(&program.package(program.root_package()).identity().name)
    );
    emit_bootstrap(&mut out, program);
    out.push_str("})\n");
    let mut files = BTreeMap::from([(RUNTIME_FILE.to_owned(), out)]);
    for activation in program.activations() {
        let namespace = program.namespace(activation.namespace);
        let name = &program.package(namespace.package).identity().name;
        if let Some(source) = linked_functions_source(program, code, namespace, name)? {
            files.insert(format!("10-linked-{name}.R"), source);
        }
    }
    let mut root = root_closures_source(program, code)?;
    root.push_str(&format!("base::assign(\".onLoad\", function(libname, pkgname) {{\n  {ROOT_RUNTIME_BINDING}[[\"bootstrap\"]](base::asNamespace(pkgname), libname, pkgname)\n}})\n"));
    files.insert(
        format!(
            "20-{}.R",
            program.package(program.root_package()).identity().name
        ),
        root,
    );
    Ok(files)
}

fn linked_functions_source(
    program: &ProgramIr,
    code: &RelocatedCode,
    namespace: &Namespace,
    package: &str,
) -> Result<Option<String>, BuildContextError> {
    let definitions = namespace_functions(program, namespace)
        .map(|(name, _, code_id)| {
            let definition = function_definition(program, code, code_id, name)?;
            Ok(match program.code(code_id).form() {
                CodeForm::Function => format!("{} = {definition}", r_string(name)),
                CodeForm::Delayed => {
                    format!("{} = .slinker_delayed({definition})", r_string(name))
                }
            })
        })
        .collect::<Result<Vec<_>, BuildContextError>>()?;
    Ok((!definitions.is_empty()).then(|| {
        format!(
            "base::local(envir = {ROOT_RUNTIME_BINDING}, {{\nfunctions[[{}]] <- list(\n{}\n)\n}})\n",
            r_string(package),
            definitions.join(",\n\n")
        )
    }))
}

fn root_closures_source(
    program: &ProgramIr,
    code: &RelocatedCode,
) -> Result<String, BuildContextError> {
    let root_on_load = program.root_artifact().on_load;
    let mut source = String::new();
    let bound_at_load = names_bound_at_load(program);
    if !bound_at_load.is_empty() {
        emit!(
            source,
            "{ROOT_RUNTIME_BINDING}[[\".slinker_declare\"]](base::environment(), {})\n",
            r_vector(bound_at_load.into_iter().map(BindingName::as_str))
        );
    }
    for (name, binding, code_id) in namespace_functions(program, program.root_namespace()) {
        let name = if Some(binding) == root_on_load {
            ROOT_ON_LOAD_BINDING
        } else {
            name.as_str()
        };
        let definition = function_definition(program, code, code_id, name)?;
        match program.code(code_id).form() {
            CodeForm::Function => {
                emit!(source, "base::assign({}, {definition})\n", r_string(name));
            }
            CodeForm::Delayed => emit!(
                source,
                "{ROOT_RUNTIME_BINDING}[[\".slinker_delay\"]](base::environment(), {}, {definition})\n",
                r_string(name)
            ),
        }
    }
    Ok(source)
}

fn names_bound_at_load(program: &ProgramIr) -> BTreeSet<&BindingName> {
    let imports = program
        .root_artifact()
        .load
        .after_activation()
        .imports()
        .iter()
        .map(|import| &import.local);
    let restored = program
        .root_namespace()
        .bindings
        .iter()
        .filter(|(_, binding)| {
            !matches!(
                program.binding(**binding).state,
                LinkBindingState::Source { .. }
            )
        })
        .map(|(name, _)| name);
    imports.chain(restored).collect()
}

fn function_definition<'a>(
    program: &ProgramIr,
    code: &'a RelocatedCode,
    code_id: CodeId,
    name: &str,
) -> Result<&'a str, BuildContextError> {
    let text = code.source(code_id);
    program
        .code(code_id)
        .assigned_value_start()
        .and_then(|start| text.get(start..))
        .ok_or_else(|| {
            BuildContextError::InvalidCode(format!("closure `{name}` code is not an assignment"))
        })
}

fn emit_bootstrap(out: &mut String, program: &ProgramIr) {
    let root = program.root_namespace();
    out.push_str("bootstrap <- function(root, libname, pkgname) {\n  .slinker_check_target()\n");
    out.push_str("  on.exit(.slinker_unregister(), add = TRUE)\n");
    for (local, removed) in program.root_artifact().load.removed_imports() {
        emit!(
            out,
            "  .slinker_stub(parent.env(root), {})",
            removed_import(local, removed)
        );
    }
    for activation in program.activations() {
        let package = program.package(program.namespace(activation.namespace).package);
        let identity = package.identity();
        emit!(
            out,
            "  namespaces[[{key}]] <- .slinker_new_namespace({key}, {}, {})",
            r_string(&identity.name),
            r_string(identity.version.as_ref()),
            key = r_string(package.registered_namespace().as_str()),
        );
    }
    for activation in program.activations() {
        emit_external_loads(out, program, &activation.external_loads);
        emit_activation(out, program, activation);
    }
    emit_external_loads(out, program, program.root_artifact().load.external_loads());
    emit!(
        out,
        "  setNamespaceInfo(root, \"imports\", {})",
        imports_info(root)
    );
    let after_activation = program.root_artifact().load.after_activation();
    for import in after_activation.imports() {
        emit!(
            out,
            "  {}",
            import_binding(program, "parent.env(root)", &import.local, import.target)
        );
    }
    if let Some(bundle) = payload_bundle(program, root) {
        emit!(
            out,
            "  .slinker_populate(root, {}, {})",
            r_string(&program.package(root.package).identity().name),
            external_payload_dependencies(program, bundle)
        );
    }
    let activated_s3 = after_activation.s3_registrations();
    if !activated_s3.is_empty() {
        emit!(
            out,
            "  .slinker_register_s3(root, {}, {})",
            s3_matrix(program, activated_s3, S3Column4::Registry),
            s3_matrix(program, &root.s3_registrations, S3Column4::Original)
        );
    }
    out.push_str("  .slinker_unregister()\n");
    if program.root_artifact().on_load.is_some() {
        emit!(
            out,
            "  fun <- get({}, envir = root, inherits = FALSE)",
            r_string(ROOT_ON_LOAD_BINDING)
        );
        out.push_str("  assign(\".onLoad\", fun, envir = root)\n  fun(libname, pkgname)\n");
    }
    out.push_str("}\n");
}

fn emit_external_loads(out: &mut String, program: &ProgramIr, packages: &[PackageId]) {
    if !packages.is_empty() {
        emit!(
            out,
            "  .slinker_load_external({}, libname, pkgname)",
            r_vector(
                packages
                    .iter()
                    .map(|package| program.package(*package).identity().name.as_str())
            )
        );
    }
}

fn emit_activation(out: &mut String, program: &ProgramIr, activation: &NamespaceActivationIr) {
    let namespace = program.namespace(activation.namespace);
    let package = program.package(namespace.package);
    let name = &package.identity().name;
    emit!(
        out,
        "  local({{\n    ns <- namespaces[[{}]]\n    imports <- parent.env(ns)",
        r_string(package.registered_namespace().as_str())
    );
    for native in &activation.native_loads {
        let symbols = native
            .symbols
            .iter()
            .map(|symbol| {
                format!(
                    "{} = {}",
                    r_string(&symbol.binding),
                    r_string(&symbol.symbol)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        emit!(
            out,
            "    .slinker_load_native(ns, {}, {}, {}, {}, c({symbols}))",
            r_string(name),
            r_string(&native.component),
            r_string(&native.alias),
            r_string(&native.library)
        );
    }
    if program
        .dataset_libraries()
        .any(|(library, _)| library == namespace.package)
    {
        emit!(out, "    .slinker_lazydata(ns, {})", r_string(name));
    }
    emit!(
        out,
        "    setNamespaceInfo(ns, \"imports\", {})",
        imports_info(namespace)
    );
    for (local, slot) in &namespace.imports {
        match slot {
            ImportSlotIr::Bound(target) => emit!(
                out,
                "    {}",
                import_binding(program, "imports", local, *target)
            ),
            ImportSlotIr::Removed(removed) => emit!(
                out,
                "    .slinker_stub(imports, {})",
                removed_import(local, removed)
            ),
        }
    }
    if namespace_functions(program, namespace).next().is_some() {
        emit!(
            out,
            "    .slinker_define(ns, functions[[{}]])",
            r_string(name)
        );
    }
    if let Some(bundle) = payload_bundle(program, namespace) {
        emit!(
            out,
            "    .slinker_populate(ns, {}, {})",
            r_string(name),
            external_payload_dependencies(program, bundle)
        );
    }
    emit!(
        out,
        "    .slinker_activate(ns, {}, {}, {}, {}, {})\n  }})",
        r_vector(activation.exports.names().iter().map(BindingName::as_str)),
        s3_matrix(program, &namespace.s3_registrations, S3Column4::Registry),
        s3_matrix(program, &namespace.s3_registrations, S3Column4::Original),
        r_vector(activation.removed_bindings.iter().map(BindingName::as_str)),
        if activation.on_load.is_some() {
            "TRUE"
        } else {
            "FALSE"
        }
    );
}

fn namespace_functions<'a>(
    program: &'a ProgramIr,
    namespace: &'a Namespace,
) -> impl Iterator<Item = (&'a BindingName, BindingId, CodeId)> {
    namespace
        .bindings
        .iter()
        .filter_map(|(name, &binding)| match program.binding(binding).state {
            LinkBindingState::Source { code, .. } => Some((name, binding, code)),
            _ => None,
        })
}

fn payload_bundle<'a>(
    program: &'a ProgramIr,
    namespace: &Namespace,
) -> Option<&'a PayloadBundleIr> {
    namespace
        .state
        .payload()
        .map(|bundle| program.payload_bundle(bundle))
}

fn external_payload_dependencies(program: &ProgramIr, bundle: &PayloadBundleIr) -> RExpr {
    r_vector(bundle.dependencies().iter().filter_map(|dependency| {
        match dependency {
            PayloadDependency::External(namespace) => Some(
                program
                    .package(program.namespace(*namespace).package)
                    .identity()
                    .name
                    .as_str(),
            ),
            PayloadDependency::Linked(_) => None,
        }
    }))
}

fn import_binding(
    program: &ProgramIr,
    imports: &str,
    local: &BindingName,
    target: BindingId,
) -> RExpr {
    let copies_unevaluated = match program.binding(target).state {
        LinkBindingState::Source { code, .. } => program.code(code).form() == CodeForm::Delayed,
        LinkBindingState::External { access, .. } => access == ExternalBindingAccess::Exported,
        _ => false,
    };
    RExpr::new(if copies_unevaluated {
        format!(
            "importIntoEnv({imports}, {}, {}, {})",
            r_string(local),
            namespace_expression(
                program,
                program.namespace(program.binding_namespace(target)).package
            ),
            r_string(&program.binding(target).name)
        )
    } else {
        format!(
            "assign({}, {}, envir = {imports})",
            r_string(local),
            binding_reference(program, target)
        )
    })
}

pub(super) fn binding_reference(program: &ProgramIr, binding: BindingId) -> RExpr {
    let namespace = program.namespace(program.binding_namespace(binding));
    let package = program.package(namespace.package);
    let exported_external = matches!(
        program.binding(binding).state,
        LinkBindingState::External {
            access: ExternalBindingAccess::Exported,
            ..
        }
    );
    if exported_external {
        RExpr::new(format!(
            "base::getExportedValue({}, {})",
            r_string(&package.identity().name),
            r_string(&program.binding(binding).name)
        ))
    } else {
        namespace_get(program, binding)
    }
}

pub(super) fn namespace_get(program: &ProgramIr, binding: BindingId) -> RExpr {
    RExpr::new(format!(
        "base::get({}, envir = {}, inherits = FALSE)",
        r_string(&program.binding(binding).name),
        namespace_expression(
            program,
            program
                .namespace(program.binding_namespace(binding))
                .package
        )
    ))
}

pub(super) fn namespace_expression(program: &ProgramIr, package: PackageId) -> RExpr {
    let root = program.package(program.root_package());
    RExpr::new(match program.package(package).registered_namespace() {
        RegisteredNamespace::Package(name) => format!("base::asNamespace({})", r_string(name)),
        RegisteredNamespace::Private(key) => format!(
            "base::asNamespace({})[[{}]][[\"namespaces\"]][[{}]]",
            r_string(&root.identity().name),
            r_string(ROOT_RUNTIME_BINDING),
            r_string(key.as_str())
        ),
    })
}

#[derive(Clone, Copy)]
enum S3Column4 {
    Registry,
    Original,
}

fn s3_matrix(program: &ProgramIr, registrations: &[S3RegistrationId], column4: S3Column4) -> RExpr {
    let rows = registrations
        .iter()
        .map(|registration| program.s3_registration(*registration))
        .collect::<Vec<_>>();
    let cells = rows
        .iter()
        .map(|row| r_string(&row.generic.name))
        .chain(rows.iter().map(|row| r_string(&row.class)))
        .chain(
            rows.iter()
                .map(|row| r_string(&program.binding(row.method).name)),
        )
        .chain(rows.iter().map(|row| match &row.generic.home {
            GenericHome::Lexical => RExpr::from("NA_character_"),
            GenericHome::Program(package) => match column4 {
                S3Column4::Registry => {
                    r_string(program.package(*package).registered_namespace().as_str())
                }
                S3Column4::Original => r_string(&program.package(*package).identity().name),
            },
            GenericHome::Optional(package) => r_string(package),
        }))
        .collect::<Vec<_>>();
    RExpr::new(format!(
        "matrix(as.character(c({})), ncol = 4L)",
        comma_separated(cells)
    ))
}

fn imports_info(namespace: &Namespace) -> RExpr {
    let records = namespace.import_records.iter().map(|record| {
        let locals = comma_separated(record.names.iter().map(|(local, _)| r_string(local)));
        let remotes = comma_separated(record.names.iter().map(|(_, remote)| r_string(remote)));
        format!(
            "{} = structure(as.character(c({remotes})), names = as.character(c({locals})))",
            r_string(&record.package)
        )
    });
    let entries = std::iter::once("base = TRUE".to_owned())
        .chain(records)
        .collect::<Vec<_>>();
    RExpr::new(format!("list({})", entries.join(", ")))
}

fn r_vector<'a>(values: impl Iterator<Item = &'a str>) -> RExpr {
    RExpr::new(format!(
        "as.character(c({}))",
        comma_separated(values.map(r_string))
    ))
}

pub(super) fn render_namespace(program: &ProgramIr) -> String {
    let before_bootstrap = program.root_artifact().load.before_bootstrap();
    let mut out = String::new();
    for name in program.root_artifact().exports.names() {
        emit!(out, "export({})", r_string(name));
    }
    for import in before_bootstrap.imports() {
        let package = program
            .namespace(program.binding_namespace(import.target))
            .package;
        emit!(
            out,
            "importFrom({}, {})",
            r_string(&program.package(package).identity().name),
            r_string(&program.binding(import.target).name)
        );
    }
    for native in &program.root_artifact().dynlibs {
        let registration = native.registration.iter().map(|fixes| {
            format!(
                ".registration = TRUE, .fixes = c({}, {})",
                r_string(&fixes.prefix),
                r_string(&fixes.suffix)
            )
        });
        let symbols = native.symbols.iter().map(|symbol| {
            format!(
                "{} = {}",
                r_string(&symbol.binding),
                r_string(&symbol.symbol)
            )
        });
        emit!(
            out,
            "useDynLib({})",
            std::iter::once(r_string(&native.component).into_source())
                .chain(registration)
                .chain(symbols)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    for registration in before_bootstrap.s3_registrations() {
        let registration = program.s3_registration(*registration);
        let generic = match &registration.generic.home {
            GenericHome::Program(package) => format!(
                "{}::{}",
                r_string(&program.package(*package).identity().name),
                r_string(&registration.generic.name)
            ),
            GenericHome::Optional(package) => format!(
                "{}::{}",
                r_string(package),
                r_string(&registration.generic.name)
            ),
            GenericHome::Lexical => r_string(&registration.generic.name).into_source(),
        };
        emit!(
            out,
            "S3method({generic}, {}, {})",
            r_string(&registration.class),
            r_string(&program.binding(registration.method).name)
        );
    }
    out
}

pub(super) fn native_library(program: &ProgramIr, package: PackageId, component: &str) -> RExpr {
    RExpr::new(format!(
        "base::getNamespaceInfo({}, \"DLLs\")[[{}]]",
        namespace_expression(program, package),
        r_string(component)
    ))
}

fn removed_import(local: &str, removed: &RemovedImportIr) -> String {
    format!(
        "{}, {}, {}",
        r_string(local),
        r_string(&removed.package),
        r_string(&removed.binding)
    )
}

pub(super) fn r_string(value: &str) -> RExpr {
    RExpr::new(format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    ))
}
