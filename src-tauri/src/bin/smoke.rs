// Headless end-to-end check: install a vanilla version exactly like the play
// button does, build the launch command and run the game until it exits.
use dvizhuhacraft_lib as dv;

fn main() {
    let id = std::env::args().nth(1).unwrap_or_else(|| "1.20.1".to_string());
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async move {
        let Some(home) = std::env::var_os("HOME") else { return };
        let root = std::path::PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("DvizhuhaCraft");
        std::fs::create_dir_all(&root).unwrap();

        let manifest = dv::manifest::load(&root, dv::manifest::Channel::Release, true).await.unwrap();
        if !dv::version::json_path(&root, &id).exists() {
            if let Some(row) = manifest.versions.iter().find(|v| v.id == id) {
                dv::version::fetch_remote(&root, &row.url, &id).await.unwrap();
            }
        }
        let ch = dv::version::chain(&root, &id).unwrap();
        let resolved = dv::version::resolve(&ch);
        println!("main={:?} libs={} maven={}", resolved.main_class, resolved.libraries.len(), resolved.maven_files.len());

        let major = dv::launcher::java_major(&ch);
        let (java, desc) = dv::runtime::ensure(&root, major, |_| {}).await.unwrap();
        println!("java {major}: {desc} -> {}", java.display());

        let client = dv::util::http();
        if let Some(t) = dv::version::client_jar_task(&root, &id, &ch) {
            dv::util::download_all(&client, vec![t], 1, |_| {}).await.unwrap();
        }
        let tasks: Vec<_> = resolved
            .maven_files
            .iter()
            .map(|(p, u)| dv::util::Task { url: u.clone(), dest: root.join("libraries").join(p), size: None, sha1: None, force: false })
            .collect();
        dv::util::download_all(&client, tasks, 12, |_| {}).await.unwrap();
        if let Some((aid, aurl)) = dv::version::asset_index(&ch) {
            let v = dv::assets::ensure_index(&root, &aid, &aurl).await.unwrap();
            dv::assets::ensure_all(&root, &dv::assets::parse(&aid, &v), |_| {}).await.unwrap();
        }
        dv::assets::extract_natives(&root, &id, &ch, &resolved).unwrap();

        let spec = dv::launch::LaunchSpec {
            id: id.clone(),
            java,
            memory_mb: 2048,
            width: 1280,
            height: 720,
            username: "SmokeTest".into(),
            uuid: dv::launch::login::offline_uuid("SmokeTest"),
            account: None,
            language: String::new(),
            fast_launch: false,
            game_dir: None,
        };
        let built = dv::launch::build(&root, &spec).unwrap();
        std::fs::write(root.join("logs").join("smoke-args.txt"), built.args.join("\n")).unwrap();
        let log = std::fs::File::create(root.join("logs").join("smoke.log")).unwrap();
        let status = std::process::Command::new(&built.program)
            .args(&built.args)
            .current_dir(&built.cwd)
            .stdout(std::process::Stdio::from(log.try_clone().unwrap()))
            .stderr(std::process::Stdio::from(log))
            .status();
        println!("exit: {:?}", status);
        println!("---- {}", root.join("logs").join("smoke.log").display());
    });
}
