//! send-to-claude entry point.
//!
//! Thin CLI: argument parsing and dispatch to the X11 GUI (`ui::run`) or the
//! phase-1 CLI helpers (`--capture`, `--print-config`, `--dry-run`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod ui;

use send_to_claude::config::Config;
use send_to_claude::image::save_png;
use send_to_claude::paths;
use send_to_claude::screenshot::capture_screen;
use send_to_claude::template::{expand_template, render_prompt, LaunchContext};

const VERSION: &str = env!("SEND_TO_CLAUDE_VERSION");

#[derive(Default)]
struct Args {
    config: Option<PathBuf>,
    screenshot: Option<PathBuf>,
    capture: Option<PathBuf>,
    dry_run: bool,
    print_config: bool,
    help: bool,
    version: bool,
    project: Option<String>,
    agent: Option<String>,
    prompt: Option<String>,
    problem_title: Option<String>,
    branch_name: Option<String>,
    select: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut take_value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().ok_or_else(|| format!("missing value for {name}")),
            }
        };
        match flag.as_str() {
            "--help" | "-h" => args.help = true,
            "--version" | "-V" => args.version = true,
            "--dry-run" => args.dry_run = true,
            "--print-config" => args.print_config = true,
            "--config" => args.config = Some(PathBuf::from(take_value("--config")?)),
            "--screenshot" => args.screenshot = Some(PathBuf::from(take_value("--screenshot")?)),
            "--capture" | "--capture-test" => {
                args.capture = Some(PathBuf::from(take_value("--capture")?))
            }
            "--project" => args.project = Some(take_value("--project")?),
            "--agent" => args.agent = Some(take_value("--agent")?),
            "--prompt" => args.prompt = Some(take_value("--prompt")?),
            "--problem-title" => args.problem_title = Some(take_value("--problem-title")?),
            "--branch-name" => args.branch_name = Some(take_value("--branch-name")?),
            "--select" => args.select = Some(take_value("--select")?),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn print_help() {
    println!(
        "send-to-claude {VERSION}\n\
         Screenshot selection -> prompt -> launch a coding agent.\n\
         \n\
         USAGE:\n\
         \tsend-to-claude [OPTIONS]\n\
         \n\
         Without options the GUI starts immediately: the screen is captured via\n\
         the XDG portal, a fullscreen overlay lets you drag a selection, then a\n\
         form offers three choices (agent profile, project profile, prompt) and a\n\
         Settings modal (Ctrl+,); Start generates problem metadata via DeepInfra\n\
         and launches the selected agent profile.\n\
         \n\
         OPTIONS:\n\
         \t-h, --help                 Print this help\n\
         \t-V, --version              Print version\n\
         \t--config <path>            Config file (default: {config})\n\
         \t--screenshot <png>         Use an existing PNG instead of live capture (GUI)\n\
         \t--select x,y,w,h           Skip drag; crop this source-image rect (GUI).\n\
         \t                           x,y,w,h are source screenshot/image pixels, clamped.\n\
         \t--capture <out.png>        Capture the screen via portal to a PNG and exit\n\
         \t--print-config             Print the effective config and exit\n\
         \t--dry-run                  CLI mode: print selected data and expanded command, do not launch\n\
         \t--project <name>           Project profile for --dry-run (default: last used)\n\
         \t--agent <name>             Agent profile for --dry-run (default: last used)\n\
         \t--prompt <text>            Prompt for --dry-run\n\
         \t--problem-title <title>    AI problem title for --dry-run\n\
         \t--branch-name <name>       Branch slug for --dry-run\n\
         \n\
         HOTKEY:\n\
         \tThe global hotkey is configured in Settings -> «Горячая клавиша»\n\
         \t(recorded in-app; registered as a GNOME custom keybinding via gsettings).\n\
         \n\
         --dry-run is CLI-only and takes precedence over --screenshot/--select.",
        config = paths::config_path().display()
    );
}

fn dry_run(args: &Args, cfg_path: &Path) -> Result<(), String> {
    let cfg = Config::load(cfg_path);
    println!("config: {}", cfg_path.display());
    let Some(project_name) = args.project.as_deref() else {
        println!("agents: {}", cfg.agents.len());
        for agent in &cfg.agents {
            println!("  {} = {}", agent.name, agent.command);
        }
        println!("projects: {}", cfg.projects.len());
        for project in &cfg.projects {
            println!(
                "  {} = {} (title: {})",
                project.name, project.folder, project.title
            );
        }
        println!("dry-run: no --project selected; nothing to expand");
        return Ok(());
    };
    let project = cfg.get_project(project_name).ok_or_else(|| {
        format!(
            "project '{project_name}' not found in {}",
            cfg_path.display()
        )
    })?;
    let agent = match args.agent.as_deref() {
        Some(name) => cfg
            .get_agent(name)
            .ok_or_else(|| format!("agent '{name}' not found in {}", cfg_path.display()))?,
        None => cfg
            .selected_agent()
            .ok_or_else(|| "no agent profiles in config".to_string())?,
    };
    let image = args
        .screenshot
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let prompt = render_prompt(args.prompt.as_deref().unwrap_or(""), &image);
    let problem_title = args.problem_title.clone().unwrap_or_default();
    let branch_name = args.branch_name.clone().unwrap_or_default();
    let ctx = LaunchContext {
        project: project.name.clone(),
        folder: project.folder.clone(),
        title: project.title.clone(),
        prompt,
        problem_title,
        branch_name,
        image,
    };
    println!("agent: {}", agent.name);
    println!("project: {}", ctx.project);
    println!("folder: {}", ctx.folder);
    println!("title: {}", ctx.title);
    println!("problem_title: {}", ctx.problem_title);
    println!("branch_name: {}", ctx.branch_name);
    println!("image: {}", ctx.image);
    println!("prompt: {}", ctx.prompt.replace('\n', "\\n"));
    let expanded = expand_template(&agent.command, &ctx)?;
    println!("command: {expanded}");
    Ok(())
}

fn run() -> Result<ExitCode, String> {
    let args = parse_args().map_err(|e| {
        eprintln!("error: {e}\nTry `send-to-claude --help`.");
        e
    })?;
    if args.help {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }
    if args.version {
        println!("send-to-claude {VERSION}");
        return Ok(ExitCode::SUCCESS);
    }
    let cfg_path = args.config.clone().unwrap_or_else(paths::config_path);

    if let Some(out) = &args.capture {
        let img = capture_screen()?;
        save_png(out, &img)?;
        println!("captured {}x{} -> {}", img.width, img.height, out.display());
        return Ok(ExitCode::SUCCESS);
    }
    if args.print_config {
        let cfg = Config::load(&cfg_path);
        print!("{}", cfg.to_text());
        return Ok(ExitCode::SUCCESS);
    }
    if args.dry_run {
        dry_run(&args, &cfg_path)?;
        return Ok(ExitCode::SUCCESS);
    }
    let select = match &args.select {
        Some(raw) => Some(parse_select(raw)?),
        None => None,
    };
    let ui_opts = ui::UiOptions {
        screenshot: args.screenshot.clone(),
        select,
        config: cfg_path,
    };
    let code = ui::run(ui_opts)?;
    Ok(ExitCode::from(code.clamp(0, 255) as u8))
}

fn parse_select(raw: &str) -> Result<(i32, i32, u32, u32), String> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 4 {
        return Err(format!("invalid --select value {raw:?}: expected x,y,w,h"));
    }
    let x: i32 = parts[0]
        .trim()
        .parse()
        .map_err(|_| format!("invalid --select x: {:?}", parts[0]))?;
    let y: i32 = parts[1]
        .trim()
        .parse()
        .map_err(|_| format!("invalid --select y: {:?}", parts[1]))?;
    let w: i32 = parts[2]
        .trim()
        .parse()
        .map_err(|_| format!("invalid --select w: {:?}", parts[2]))?;
    let h: i32 = parts[3]
        .trim()
        .parse()
        .map_err(|_| format!("invalid --select h: {:?}", parts[3]))?;
    if w <= 0 || h <= 0 {
        return Err("--select width and height must be positive".into());
    }
    Ok((x, y, w as u32, h as u32))
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_select_accepts_source_image_rect() {
        assert_eq!(parse_select("10,20,300,400").unwrap(), (10, 20, 300, 400));
        assert_eq!(parse_select(" -5 , 0 , 10 , 20 ").unwrap(), (-5, 0, 10, 20));
        for bad in ["1,2,3", "1,2,0,4", "1,2,4,-1", "a,2,3,4", ""] {
            assert!(parse_select(bad).is_err(), "{bad:?}");
        }
    }
}
