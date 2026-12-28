use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_contentmapper::{
    Error, Host, Mapper, OptionDiagnostic, Project, ProjectSpec, Request, TransformResultFiles,
};
use tsrs_core::{P, tspath};
use tsrs_tsoptions::ParsedCommandLine;

// project/contentmapperproject.go:22 (Go's project package; here so tsrs_lint, whose programs also load referenced
// projects' sources, uses it too.) The content mapper project of a program that uses the sources of its project
// references: one mapper project per configuration (the root and each config it references, transitively) that
// declares content mappers, with each transform routed to the project that owns its mapper.
#[derive(Default)]
struct ContentMapperProjects {
    projects: Vec<Arc<dyn Project>>,
    by_mapper: FxHashMap<usize, usize>,
    packages: Vec<String>,
}

// contentmapperproject.go:30. Mappers are matched by address, so `get_reference` must return the command lines the
// program's own host returns from `get_resolved_project_reference`, so the projects share the same mapper lists.
pub fn new_content_mapper_projects<'db>(
    db: tsrs_tsoptions::ConfigDb<'db>,
    host: &dyn Host,
    root: P<'db, ParsedCommandLine<'db>>,
    get_reference: impl Fn(&str) -> Option<P<'db, ParsedCommandLine<'db>>>,
) -> Option<Arc<dyn Project>> {
    let mut result = ContentMapperProjects::default();
    let mut seen = FxHashSet::default();
    let mut pending = vec![root];
    while let Some(config) = pending.pop() {
        let config = config.get();
        if !seen.insert(config.config_name().to_owned()) {
            continue;
        }
        if !config.content_mappers().is_empty() {
            let Some(project) = host.project(ProjectSpec {
                config_file_name: config.config_name().to_string(),
                mappers: config.shared_content_mappers(),
                compiler_options: config
                    .compiler_options()
                    .map(|options| db.mapper_options(options)),
            }) else {
                // `host.project` returns `None` only once the host is closed; drop partial projects rather than
                // returning a composite project that omits remaining configs.
                let _ = result.close();
                return None;
            };
            for mapper in config.content_mappers() {
                result.by_mapper.insert(std::ptr::from_ref(mapper) as usize, result.projects.len());
                if !mapper.definition.package.is_empty()
                    && mapper.contribution_id.is_empty()
                    && !mapper.package_directory.is_empty()
                {
                    result
                        .packages
                        .push(tspath::combine_paths(&mapper.package_directory, &["package.json"]));
                }
            }
            result.projects.push(project);
        }
        pending.extend(
            config
                .resolved_project_reference_paths()
                .iter()
                .rev()
                .filter_map(|name| get_reference(name)),
        );
    }
    if result.projects.is_empty() { None } else { Some(Arc::new(result)) }
}

impl ContentMapperProjects {
    fn owner(&self, mapper: &Mapper) -> Option<&dyn Project> {
        let index = self.by_mapper.get(&(std::ptr::from_ref(mapper) as usize))?;
        Some(&*self.projects[*index])
    }

    fn for_each_project(
        &self,
        mut action: impl FnMut(&dyn Project) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut errors = Vec::new();
        for project in &self.projects {
            if let Err(error) = action(&**project) {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(Error::Other(errors.join("\n"))) }
    }
}

impl Project for ContentMapperProjects {
    fn identity(&self, mapper: &Mapper) -> Result<String, Error> {
        self.owner(mapper).map_or_else(|| Ok(String::new()), |project| project.identity(mapper))
    }

    fn transform<'db>(
        &self,
        db: tsrs_ast::Db<'db>,
        mapper: &Mapper,
        request: Request<'_>,
    ) -> Result<TransformResultFiles<'db>, Error> {
        self.owner(mapper).ok_or(Error::ProjectUnavailable)?.transform(db, mapper, request)
    }

    fn identities(&self) -> Result<Vec<String>, Error> {
        let mut result = Vec::new();
        for project in &self.projects {
            result.extend(project.identities()?);
        }
        result.sort();
        result.dedup();
        Ok(result)
    }

    fn watched_files(&self) -> Result<Vec<String>, Error> {
        let mut files = Vec::new();
        self.collect_watched_files(&mut files)?;
        files.sort();
        files.dedup();
        Ok(files)
    }

    fn collect_watched_files(&self, files: &mut Vec<String>) -> Result<(), Error> {
        files.extend_from_slice(&self.packages);
        self.for_each_project(|project| project.collect_watched_files(files))
    }

    fn diagnostics(&self) -> Vec<OptionDiagnostic> {
        self.projects.iter().flat_map(|project| project.diagnostics()).collect()
    }

    fn refresh(&self) -> Result<(), Error> {
        self.for_each_project(|project| project.refresh())
    }

    fn close(&self) -> Result<(), Error> {
        self.for_each_project(|project| project.close())
    }
}
