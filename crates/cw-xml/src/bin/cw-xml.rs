use std::path::PathBuf;

use cw_xml::{
    compile_document, parse_document, parse_test_spec, resolve_timeline, run_cw_xml_tests,
    validate, write_compile_package, CwXmlError, CwXmlTestEvidence,
};

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32, CwXmlError> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        print_usage();
        return Ok(1);
    };
    let Some(path) = args.next() else {
        print_usage();
        return Ok(1);
    };
    let mut out_dir = None;
    let mut spec_path = None;
    let mut render_report_path = None;
    let rest: Vec<_> = args.collect();
    if command == "compile" {
        match rest.as_slice() {
            [flag, out] if flag == "--out" => out_dir = Some(PathBuf::from(out)),
            _ => {
                print_usage();
                return Ok(1);
            }
        }
    } else if command == "test" {
        match rest.as_slice() {
            [spec] => spec_path = Some(PathBuf::from(spec)),
            [spec, flag, report] if flag == "--render-report" => {
                spec_path = Some(PathBuf::from(spec));
                render_report_path = Some(PathBuf::from(report));
            }
            _ => {
                print_usage();
                return Ok(1);
            }
        }
    } else if !rest.is_empty() {
        print_usage();
        return Ok(1);
    }

    let path = PathBuf::from(path);
    let xml = std::fs::read_to_string(path)?;
    let doc = parse_document(&xml)?;

    match command.as_str() {
        "validate" => {
            let report = validate(&doc);
            print!("{report}");
            Ok(if report.has_errors() { 1 } else { 0 })
        }
        "timeline" => {
            let report = validate(&doc);
            if report.has_errors() {
                print!("{report}");
                return Ok(1);
            }
            let timeline = resolve_timeline(&doc)?;
            print!("{timeline}");
            Ok(0)
        }
        "compile" => {
            let Some(out_dir) = out_dir else {
                print_usage();
                return Ok(1);
            };
            let package = compile_document(&doc)?;
            write_compile_package(&package, &out_dir)?;
            println!("Wrote CW XML compile package to {}", out_dir.display());
            Ok(0)
        }
        "test" => {
            let Some(spec_path) = spec_path else {
                print_usage();
                return Ok(1);
            };
            let spec = parse_test_spec(&std::fs::read_to_string(spec_path)?)?;
            let render_report = render_report_path
                .map(std::fs::read_to_string)
                .transpose()?
                .map(|text| serde_json::from_str(&text))
                .transpose()?;
            let report = run_cw_xml_tests(&doc, &spec, CwXmlTestEvidence { render_report })?;
            for assertion in &report.assertions {
                let label = if assertion.passed { "ok" } else { "fail" };
                println!("{label}: {} - {}", assertion.id, assertion.message);
            }
            print!("{}", report.diagnostics);
            Ok(if report.ok { 0 } else { 1 })
        }
        _ => {
            print_usage();
            Ok(1)
        }
    }
}

fn print_usage() {
    eprintln!("usage: cw-xml validate <path>");
    eprintln!("       cw-xml timeline <path>");
    eprintln!("       cw-xml compile <path> --out <dir>");
    eprintln!("       cw-xml test <path> <spec.toml> [--render-report <report.json>]");
}
