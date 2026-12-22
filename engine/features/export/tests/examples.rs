//! Every bundled example exports SBML that loads back with the same species and reactions.
use hwacha_engine::Ctx;
use std::path::Path;

#[test]
fn every_bundled_example_exports_sbml() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../app/assets/examples");
    let (mut n, mut bad) = (0, vec![]);
    for f in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "ant" || e == "txt")) {
        n += 1;
        let ctx = Ctx::for_source(&std::fs::read_to_string(&f).unwrap()).unwrap();
        let r = hwacha_export::sbml_of(&ctx).map_err(|e| e.message).and_then(|sbml| {
            let mut back = hwacha_engine::RoadRunner::new();
            back.load_sbml(&sbml, None).map_err(|e| e.to_string())?;
            let same = ctx.with_model(|m| Ok(m.floating_ids() == back.floating_ids() && m.reaction_ids() == back.reaction_ids())).unwrap();
            if same { Ok(()) } else { Err("the exported model differs".into()) }
        });
        if let Err(e) = r { bad.push(format!("{}: {e}", f.file_name().unwrap().to_string_lossy())); }
    }
    assert!(n >= 30 && bad.is_empty(), "{n} examples; {bad:#?}");
}
