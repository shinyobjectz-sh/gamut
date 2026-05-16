use std::path::Path;

use crate::{CompilePackage, CwXmlError};

pub fn write_compile_package(package: &CompilePackage, out_dir: &Path) -> Result<(), CwXmlError> {
    std::fs::create_dir_all(out_dir)?;
    std::fs::create_dir_all(out_dir.join("ffmpeg"))?;
    std::fs::create_dir_all(out_dir.join("hyperframes"))?;
    std::fs::create_dir_all(out_dir.join("evidence"))?;

    write_json(out_dir.join("edit-ir.json"), &package.edit_ir)?;
    write_json(out_dir.join("render-plan.json"), &package.render_plan)?;
    write_json(out_dir.join("ffmpeg/plan.json"), &package.ffmpeg_plan)?;
    std::fs::write(
        out_dir.join("ffmpeg/render.sh"),
        &package.ffmpeg_plan.script,
    )?;
    std::fs::write(
        out_dir.join("hyperframes/index.html"),
        &package.hyperframes_plan.html,
    )?;
    write_json(out_dir.join("evidence/checks.json"), &package.checks)?;
    Ok(())
}

fn write_json(path: impl AsRef<Path>, value: &impl serde::Serialize) -> Result<(), CwXmlError> {
    let text = serde_json::to_string_pretty(value)?;
    std::fs::write(path, format!("{text}\n"))?;
    Ok(())
}
