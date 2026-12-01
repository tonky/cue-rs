use super::{LoadOptions, PackageLoader};
use crate::fs::{FileProvider, MemFs};
use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct FileProbeSpy {
    files: MemFs,
    probes: RefCell<Vec<PathBuf>>,
}

impl FileProvider for FileProbeSpy {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.files.canonicalize(path)
    }

    fn exists(&self, path: &Path) -> bool {
        self.files.exists(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.probes.borrow_mut().push(path.to_path_buf());
        self.files.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.files.is_dir(path)
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        self.files.read_to_string(path)
    }

    fn read_dir(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        self.files.read_dir(dir)
    }
}

#[test]
fn importing_root_package_skips_metadata_for_non_cue_entries() {
    let mut fs = FileProbeSpy::default();
    let root = Path::new("/mem/workspace");
    let definitions = root.join("runtime.cue");
    let readme = root.join("README.md");
    let cue_directory = root.join("fixtures.cue");
    let env = root.join("roles/browser/env.cue");
    fs.files.write(
        root.join("cue.mod/module.cue"),
        "module: \"example.com/workspace\"\n",
    );
    fs.files
        .write(&definitions, "package runtime\n#Port: 6386\n");
    fs.files.write(&readme, "Documentation\n");
    fs.files.write(cue_directory.join("README.md"), "Fixture\n");
    fs.files.write(
        &env,
        "package browser\nimport \"example.com/workspace:runtime\"\nport: runtime.#Port\n",
    );

    let (evaluator, value) =
        PackageLoader::load_file_with_fs(&env, &LoadOptions::default(), &fs).unwrap();
    assert_eq!(evaluator.to_json(value).unwrap()["port"], 6386);
    let probes = fs.probes.borrow();
    assert!(probes.contains(&definitions));
    assert!(probes.contains(&cue_directory));
    assert!(!probes.contains(&readme), "non-CUE sibling was probed");
}
