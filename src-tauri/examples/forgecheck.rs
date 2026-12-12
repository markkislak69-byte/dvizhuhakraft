use dvizhuhacraft_lib as dv;
fn main() {
    let data = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Application Support/DvizhuhaCraft");
    let root = data.join("game");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let java = dv::runtime::ensure(&root, 17, |_| {}).await.unwrap().0;
        let r = dv::launch::loaders::install_forge(&root, &java, "1.20.1", &|m| println!("[log] {m}")).await;
        println!("RESULT: {r:?}");
    });
}
