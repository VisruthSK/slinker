use slinker_core::ir::{
    BindingId, BindingLookup, ClosureHome, CodeId, ImportSlotIr, LinkBindingState,
    LinkNamespaceState, NamespaceId, NamespaceLoad, PackageId, ProgramIr, RelocationTarget,
    ResourceId, S3RegistrationId,
};
use std::collections::BTreeSet;
use std::fmt::Write as _;

pub struct Canonical<'a> {
    program: &'a ProgramIr,
}

impl<'a> Canonical<'a> {
    pub fn new(program: &'a ProgramIr) -> Self {
        Self { program }
    }

    fn package(&self, id: PackageId) -> String {
        let identity = self.program.package(id).identity();
        format!("{}@{}", identity.name, identity.image_fingerprint)
    }

    fn loads(&self, loads: &[NamespaceLoad]) -> Vec<String> {
        loads
            .iter()
            .map(|load| match load {
                NamespaceLoad::Linked(namespace) => self.namespace(*namespace),
                NamespaceLoad::External(package) => self.package(*package),
            })
            .collect()
    }

    fn namespace(&self, id: NamespaceId) -> String {
        self.package(self.program.namespace(id).package)
    }

    fn binding(&self, id: BindingId) -> String {
        format!(
            "{}::{}",
            self.namespace(self.program.binding_namespace(id)),
            self.program.binding(id).name
        )
    }

    fn code(&self, id: CodeId) -> String {
        let code = self.program.code(id);
        format!("code[{}|{}]", code.normalized_shape(), code.source())
    }

    fn resource(&self, id: ResourceId) -> String {
        let resource = self.program.resource(id);
        format!(
            "resource({}:{})",
            self.package(resource.package),
            resource.path
        )
    }

    fn s3(&self, id: S3RegistrationId) -> String {
        let registration = self.program.s3_registration(id);
        format!(
            "s3({} {:?} {} -> {})",
            self.namespace(registration.owner_namespace),
            registration.generic,
            registration.class,
            self.binding(registration.method)
        )
    }

    fn relocation_target(&self, target: &RelocationTarget) -> String {
        match target {
            RelocationTarget::Binding { target, lookup } => {
                let lookup = match lookup {
                    BindingLookup::Exported { exporter, name } => {
                        format!("exported by {} as {name}", self.package(*exporter))
                    }
                    BindingLookup::Internal => "internal".to_owned(),
                };
                format!("binding {} {lookup}", self.binding(*target))
            }
            RelocationTarget::Namespace { package, operation } => {
                format!("namespace {} {operation:?}", self.package(*package))
            }
            RelocationTarget::Resource { target } => format!("resource {}", self.resource(*target)),
            RelocationTarget::AbsentResource => "absent-resource".to_owned(),
            RelocationTarget::NamespaceArgument { package } => {
                format!("namespace-argument {}", self.package(*package))
            }
            RelocationTarget::DescriptionArgument { description } => {
                format!("description-argument {}", self.resource(*description))
            }
            RelocationTarget::Dataset { package, dataset } => {
                format!("dataset {} {dataset}", self.package(*package))
            }
            RelocationTarget::DataArgument { package } => {
                format!("data-argument {}", self.package(*package))
            }
            RelocationTarget::NativeSymbol {
                package,
                component,
                symbol,
                interface,
            } => format!(
                "native-symbol {} {component} {interface:?} {symbol}",
                self.package(*package)
            ),
            RelocationTarget::NativeLibrary { package, component } => {
                format!("native-library {} {component}", self.package(*package))
            }
            other => format!("{other:?}"),
        }
    }

    pub fn render(&self) -> String {
        let program = self.program;
        let mut lines = BTreeSet::<String>::new();
        let mut ordered = Vec::<String>::new();

        lines.insert(format!("target {:?}", program.target()));
        lines.insert(format!("root {}", self.package(program.root_package())));
        for (id, package) in program.packages() {
            lines.insert(format!("package {} {package:?}", self.package(id)));
        }
        for namespace in program.namespaces() {
            let key = self.package(namespace.package);
            let state = match namespace.state {
                LinkNamespaceState::Root { .. } => "root",
                LinkNamespaceState::Linked { .. } => "linked",
                LinkNamespaceState::External => "external",
            };
            lines.insert(format!("namespace {key} {state}"));
            for (name, binding) in &namespace.bindings {
                let state = match &program.binding(*binding).state {
                    LinkBindingState::Unbound { .. } => "unbound".to_owned(),
                    LinkBindingState::Source { code, .. } => self.code(*code),
                    LinkBindingState::Payload { .. } => "payload".to_owned(),
                    LinkBindingState::External { access, .. } => format!("external {access:?}"),
                };
                lines.insert(format!("binding {key}::{name} = {state}"));
            }
            for (name, slot) in &namespace.imports {
                let slot = match slot {
                    ImportSlotIr::Bound(binding) => self.binding(*binding),
                    ImportSlotIr::Removed(removed) => format!("removed {removed:?}"),
                };
                lines.insert(format!("import {key}::{name} <- {slot}"));
            }
            for record in &namespace.import_records {
                lines.insert(format!("import-record {key} {record:?}"));
            }
            for registration in &namespace.s3_registrations {
                lines.insert(format!("namespace-s3 {key} {}", self.s3(*registration)));
            }
        }
        for (_, resource) in program.indexed_resources() {
            lines.insert(format!(
                "resource {}:{}",
                self.package(resource.package),
                resource.path
            ));
        }
        for (package, library) in program.dataset_libraries() {
            lines.insert(format!(
                "datasets {} {:?} {:?}",
                self.package(package),
                library.objects(),
                library.sets()
            ));
        }
        for (_, bundle) in program.indexed_payload_bundles() {
            let namespace = self.namespace(bundle.namespace());
            let bindings = bundle
                .bindings()
                .iter()
                .map(|binding| self.binding(*binding))
                .collect::<BTreeSet<_>>();
            let patches = bundle
                .closure_patches()
                .iter()
                .map(|patch| {
                    format!(
                        "{} {} {}",
                        match &patch.home {
                            ClosureHome::Namespace => "namespace".to_owned(),
                            ClosureHome::Reached { root, steps } => format!("{root} {steps:?}"),
                        },
                        patch.binding,
                        self.code(patch.code)
                    )
                })
                .collect::<BTreeSet<_>>();
            let dependencies = bundle
                .dependencies()
                .iter()
                .map(|dependency| format!("{:?}", self.namespace(dependency.namespace())))
                .collect::<BTreeSet<_>>();
            lines.insert(format!(
                "payload {namespace} {bindings:?} {patches:?} {dependencies:?}"
            ));
        }
        for relocation in program.relocations() {
            let code = program.code(relocation.site.code);
            lines.insert(format!(
                "relocation {} {:?} -> {}",
                self.code(relocation.site.code),
                code.occurrence(relocation.site.occurrence),
                self.relocation_target(&relocation.target)
            ));
        }
        for activation in program.activations() {
            ordered.push(format!(
                "activation {} loads_first={:?} on_load={:?} natives={:?} exports={:?} removed={:?}",
                self.namespace(activation.namespace),
                self.loads(&activation.loads_first),
                activation.on_load.map(|binding| self.binding(binding)),
                activation.native_loads,
                activation.exports.names(),
                activation.removed_bindings,
            ));
        }
        let root = program.root_artifact();
        lines.insert(format!(
            "root-artifact loads_first={:?} description={:?} exports={:?} natives={:?} on_load={:?}",
            self.loads(root.load.loads_first()),
            root.description,
            root.exports.names(),
            root.dynlibs,
            root.on_load.map(|binding| self.binding(binding)),
        ));
        for import in root.load.namespace_imports() {
            lines.insert(format!(
                "root-load import {} <- {}",
                import.local,
                self.binding(import.target)
            ));
        }
        for (stage, registrations) in [
            ("namespace", root.load.namespace_s3()),
            ("bootstrap", root.load.bootstrap_s3()),
        ] {
            for registration in registrations {
                lines.insert(format!("root-load {stage} s3 {}", self.s3(*registration)));
            }
        }

        let mut output = String::new();
        for line in lines {
            let _ = writeln!(output, "{line}");
        }
        for line in ordered {
            let _ = writeln!(output, "{line}");
        }
        output
    }
}
