use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use powerbread_tui::{app::App, ui};
use ratatui::crossterm::event::{self, Event, KeyEventKind};

const FRAME: Duration = Duration::from_millis(50);
const USAGE: &str = "\
usage: powerbread-tui [PORT] [--record-to FOLDER]

Shows live measurements from a XIAO PowerBread. Without PORT it offers a list.
Recordings go to FOLDER, by default the current one.";

fn parse(mut args: impl Iterator<Item = String>) -> Result<(Option<String>, PathBuf), String> {
    let mut port = None;
    let mut folder = PathBuf::from(".");
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(USAGE.into()),
            "--record-to" => folder = args.next().ok_or("--record-to needs a folder")?.into(),
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}\n\n{USAGE}")),
            _ if port.is_some() => return Err(format!("only one port, please\n\n{USAGE}")),
            _ => port = Some(arg),
        }
    }
    if !folder.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    Ok((port, folder))
}

fn main() -> ExitCode {
    let (port, folder) = match parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) if message == USAGE => {
            println!("{message}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("powerbread-tui: {message}");
            return ExitCode::from(2);
        }
    };

    let mut app = App::new(port, folder);
    let result = ratatui::run(|terminal| -> std::io::Result<()> {
        while !app.quit {
            app.update();
            terminal.draw(|frame| ui::draw(frame, &app))?;
            let next = Instant::now() + FRAME;
            while event::poll(next.saturating_duration_since(Instant::now()))? {
                if let Event::Key(key) = event::read()?
                    && key.kind != KeyEventKind::Release
                {
                    app.key(key);
                }
            }
        }
        Ok(())
    });
    app.close();
    if let Some(saved) = &app.saved {
        println!("{saved}");
    }
    if let Err(error) = result {
        eprintln!("powerbread-tui: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
