use super::BuildContextError;
use super::relocated::{RelocatedCode, kept_access_table};
use crate::ir::{
    BindingId, BindingName, CodeForm, CodeId, ExternalBindingAccess, GenericHome, ImportSlotIr,
    LinkBindingState, Namespace, NamespaceActivationIr, PackageId, PayloadBundleIr,
    PayloadDependency, ProgramIr, RegisteredNamespace, S3RegistrationId,
};
use crate::package::BindingOrigin;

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
    for namespace in filled_namespaces(program) {
        emit!(out, "{}", names_table(program, namespace));
    }
    if !program.kept_accesses().is_empty() {
        emit!(out, "kept_accesses <- {}", kept_access_table(program));
    }
    emit_bootstrap(&mut out, program);
    out.push_str("})\n");
    let mut files = BTreeMap::from([(RUNTIME_FILE.to_owned(), out)]);
    for activation in program.activations() {
        let namespace = program.namespace(activation.namespace);
        let name = &program.package(namespace.package).identity().name;
        let functions = namespace_functions(program, namespace);
        if let Some(source) = delayed_definitions_source(program, code, functions, name)? {
            files.insert(format!("10-linked-{name}.R"), source);
        }
    }
    let root_name = &program.package(program.root_package()).identity().name;
    let mut root = root_closures_source(program, code)?;
    if let Some(source) =
        delayed_definitions_source(program, code, root_sysdata_functions(program), root_name)?
    {
        root.push_str(&source);
    }
    emit!(
        root,
        "base::assign(\".onLoad\", base::get(\"bootstrap\", envir = {ROOT_RUNTIME_BINDING}))"
    );
    emit!(
        root,
        "base::get(\".slinker_expect\", envir = {ROOT_RUNTIME_BINDING})(base::environment(), {})",
        r_string(root_name)
    );
    files.insert(format!("20-{root_name}.R"), root);
    Ok(files)
}

fn filled_namespaces(program: &ProgramIr) -> impl Iterator<Item = &Namespace> {
    program
        .activations()
        .iter()
        .map(|activation| program.namespace(activation.namespace))
        .chain(std::iter::once(program.root_namespace()))
}

fn names_table(program: &ProgramIr, namespace: &Namespace) -> RExpr {
    let mut direct = BTreeMap::<&str, Vec<(&BindingName, &str)>>::new();
    let mut exported = BTreeMap::<&str, Vec<(&BindingName, &str)>>::new();
    let mut removed = Vec::new();
    let declared = if namespace.package == program.root_package() {
        program.root_artifact().load.namespace_imports()
    } else {
        &[]
    }
    .iter()
    .map(|import| import.local.as_str())
    .collect::<BTreeSet<_>>();
    for (local, slot) in &namespace.imports {
        if declared.contains(local.as_str()) {
            continue;
        }
        match slot {
            ImportSlotIr::Bound(target) => {
                let binding = program.binding(*target);
                let package = program
                    .namespace(program.binding_namespace(*target))
                    .package;
                let sources = match binding.state {
                    LinkBindingState::External {
                        access: ExternalBindingAccess::Exported,
                        ..
                    } => &mut exported,
                    _ => &mut direct,
                };
                sources
                    .entry(program.package(package).registered_namespace().as_str())
                    .or_default()
                    .push((local, binding.name.as_str()));
            }
            ImportSlotIr::Removed(target) => removed.push(format!(
                "{} = c({}, {})",
                r_string(local),
                r_string(&target.package),
                r_string(&target.binding)
            )),
        }
    }
    let sources = |sources: BTreeMap<&str, Vec<(&BindingName, &str)>>| {
        comma_separated(sources.into_iter().map(|(source, names)| {
            format!(
                "{} = {}",
                r_string(source),
                named_strings(
                    names
                        .into_iter()
                        .map(|(local, name)| (local.as_str(), name))
                )
            )
        }))
    };
    let records = comma_separated(namespace.import_records.iter().map(|record| {
        format!(
            "{} = {}",
            r_string(&record.package),
            named_strings(
                record
                    .names
                    .iter()
                    .map(|(local, remote)| (local.as_str(), remote.as_str()))
            )
        )
    }));
    let stored = |sysdata: bool| {
        r_vector(namespace.bindings.iter().filter_map(|(name, &binding)| {
            matches!(program.binding(binding).state, LinkBindingState::Payload { origin, .. } if matches!(origin, BindingOrigin::Sysdata) == sysdata)
                .then_some(name.as_str())
        }))
    };
    RExpr::new(format!(
        "tables[[{}]] <- list(\n  records = list({records}),\n  direct = list({}),\n  exported = list({}),\n  removed = list({}),\n  declared = {},\n  stored = {},\n  sysdata = {}\n)",
        r_string(&program.package(namespace.package).identity().name),
        sources(direct),
        sources(exported),
        comma_separated(removed),
        r_vector(declared.into_iter()),
        stored(false),
        stored(true),
    ))
}

fn named_strings<'a>(names: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> RExpr {
    RExpr::new(format!(
        "structure({}, names = {})",
        r_vector(names.clone().map(|(_, value)| value)),
        r_vector(names.map(|(name, _)| name))
    ))
}

fn delayed_definitions_source<'a>(
    program: &ProgramIr,
    code: &RelocatedCode,
    functions: impl Iterator<Item = (&'a BindingName, BindingId, CodeId)>,
    package: &str,
) -> Result<Option<String>, BuildContextError> {
    let definitions = functions
        .map(|(name, binding, code_id)| {
            let name = generated_name(program, name, binding);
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
    let mut source = String::new();
    for (name, binding, code_id) in namespace_functions(program, program.root_namespace()) {
        if comes_from_sysdata(program, binding) {
            continue;
        }
        let name = generated_name(program, name, binding);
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

fn generated_name<'a>(program: &ProgramIr, name: &'a BindingName, binding: BindingId) -> &'a str {
    if Some(binding) == program.root_artifact().on_load {
        ROOT_ON_LOAD_BINDING
    } else {
        name.as_str()
    }
}

fn comes_from_sysdata(program: &ProgramIr, binding: BindingId) -> bool {
    matches!(
        program.binding(binding).state,
        LinkBindingState::Source {
            origin: BindingOrigin::Sysdata,
            ..
        }
    )
}

fn root_sysdata_functions(
    program: &ProgramIr,
) -> impl Iterator<Item = (&BindingName, BindingId, CodeId)> {
    namespace_functions(program, program.root_namespace())
        .filter(|(_, binding, _)| comes_from_sysdata(program, *binding))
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
    out.push_str("bootstrap <- function(libname, pkgname) {\n  root <- asNamespace(pkgname)\n  .slinker_check_target()\n");
    out.push_str("  on.exit(.slinker_unregister(), add = TRUE)\n");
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
    let root_name = r_string(&program.package(root.package).identity().name);
    emit!(out, "  .slinker_import(root, {root_name})");
    if root_sysdata_functions(program).next().is_some() {
        emit!(out, "  .slinker_define(root, functions[[{root_name}]])");
    }
    if let Some(bundle) = payload_bundle(program, root) {
        emit!(
            out,
            "  .slinker_populate(root, {}, {})",
            root_name,
            external_payload_dependencies(program, bundle)
        );
    }
    let activated_s3 = program.root_artifact().load.bootstrap_s3();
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
        "  local({{\n    ns <- namespaces[[{}]]",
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
    emit!(out, "    .slinker_import(ns, {})", r_string(name));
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

fn r_vector<'a>(values: impl Iterator<Item = &'a str>) -> RExpr {
    RExpr::new(format!(
        "as.character(c({}))",
        comma_separated(values.map(r_string))
    ))
}

pub(super) fn render_namespace(program: &ProgramIr) -> String {
    let load = &program.root_artifact().load;
    let mut out = String::new();
    for name in program.root_artifact().exports.names() {
        emit!(out, "export({})", r_string(name));
    }
    for import in load.namespace_imports() {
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
    for registration in load.namespace_s3() {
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

pub(super) fn generated_file(program: &ProgramIr, path: &[&str]) -> RExpr {
    RExpr::new(format!(
        "base::get(\".slinker_file\", envir = base::get({}, envir = {}))({})",
        r_string(ROOT_RUNTIME_BINDING),
        namespace_expression(program, program.root_package()),
        comma_separated(path.iter().map(|part| r_string(part)))
    ))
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
