//! `luajoon bench`: run benchmarks, and compare them with saved results. The measuring
//! itself is in runtime/luajoon/bench.lua.

use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use crate::json::{object, Json};
use crate::run::{find, finish, interpreter, no_lua, prepare, read};

/// What to call each Lua, and the commands that may start it.
const LUAS: &[(&str, &[&str])] = &[("luajit", &["luajit"]), ("lua5.4", &["lua5.4", "lua54"])];

/// How often each program runs on each Lua. LuaJIT compiles the same code differently
/// from one process to the next, so more samples in one process can't replace this.
const RUNS: usize = 10;

/// Smaller changes than this happen without any change to the code.
const SMALLEST: f64 = 1.1;

/// One run of a program that takes longer has probably hung.
const LIMIT: Duration = Duration::from_secs(600);

pub struct Options<'a> {
    paths: Vec<&'a str>,
    lua: Option<&'a str>,
    save: bool,
    json: bool,
}

impl<'a> Options<'a> {
    pub fn read(args: &[&'a str]) -> Option<Options<'a>> {
        let mut options = Options { paths: Vec::new(), lua: None, save: false, json: false };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--save" => options.save = true,
                "--json" => options.json = true,
                "--lua" => options.lua = Some(args.next()?),
                a if a.starts_with('-') => return None,
                path => options.paths.push(path),
            }
        }
        if options.paths.is_empty() {
            options.paths.push(".");
        }
        Some(options)
    }
}

/// What one benchmark took on one Lua.
#[derive(Clone, Debug, PartialEq)]
struct Timing {
    name: String,
    lua: String,
    /// For each run, how many times longer than the reference in bench.lua.
    relative: Vec<f64>,
    /// How many seconds the reference took at its fastest.
    unit: f64,
}

impl Timing {
    fn low(&self) -> f64 {
        self.relative.iter().copied().fold(f64::INFINITY, f64::min)
    }

    fn high(&self) -> f64 {
        self.relative.iter().copied().fold(0.0, f64::max)
    }

    fn median(&self) -> f64 {
        let mut all = self.relative.clone();
        all.sort_by(f64::total_cmp);
        let half = all.len() / 2;
        if all.len() % 2 == 1 {
            all[half]
        } else {
            (all[half - 1] + all[half]) / 2.0
        }
    }

    /// The same benchmark among others.
    fn among<'a>(&self, all: &'a [Timing]) -> Option<&'a Timing> {
        all.iter().find(|t| t.name == self.name && t.lua == self.lua)
    }

    /// How far most runs are from the middle, as a part of it. The furthest on each
    /// side may have been disturbed.
    fn spread(&self) -> f64 {
        let mut all = self.relative.clone();
        all.sort_by(f64::total_cmp);
        let most = if all.len() > 4 { &all[1..all.len() - 1] } else { &all[..] };
        let middle = self.median();
        most.iter().map(|s| (s - middle).abs()).fold(0.0, f64::max) / middle
    }

    /// "faster", "slower" or "same". This is the Mann-Whitney test: it looks at how
    /// often a run of one is slower than a run of the other, which would be half of the
    /// time without a change.
    fn change(&self, old: &Timing) -> &'static str {
        let (now, before) = (self.median(), old.median());
        let slower: f64 = self
            .relative
            .iter()
            .flat_map(|a| old.relative.iter().map(move |b| if a > b { 1.0 } else { f64::from(a == b) / 2.0 }))
            .sum();
        let (n, m) = (self.relative.len() as f64, old.relative.len() as f64);
        let usual = (n * m * (n + m + 1.0) / 12.0).sqrt();
        let off = slower - n * m / 2.0;
        let sure = (off.abs() - 0.5) / usual >= 2.5;
        if sure && off < 0.0 && before >= now * SMALLEST {
            "faster"
        } else if sure && off > 0.0 && now >= before * SMALLEST {
            "slower"
        } else {
            "same"
        }
    }

    fn json(&self) -> Json {
        let relative: Vec<Json> = self.relative.iter().map(|s| Json::Num(*s)).collect();
        object! { "name" => self.name.as_str(), "lua" => self.lua.as_str(), "relative" => relative }
    }

    fn from_json(json: &Json) -> Option<Timing> {
        let relative: Option<Vec<f64>> =
            json.at(&["relative"]).items().iter().map(|s| if let Json::Num(n) = s { Some(*n) } else { None }).collect();
        let relative = relative.filter(|s| !s.is_empty())?;
        Some(Timing {
            name: json.at(&["name"]).str()?.into(),
            lua: json.at(&["lua"]).str()?.into(),
            relative,
            unit: f64::INFINITY,
        })
    }
}

/// Where the results of a program are saved: `sort_bench.saved.json` for `sort_bench.joon`.
fn saved_path(entry: &Path) -> PathBuf {
    entry.with_extension("saved.json")
}

fn saved(entry: &Path) -> Result<Vec<Timing>, String> {
    let path = saved_path(entry);
    let Some(text) = read(&path) else { return Ok(Vec::new()) };
    let all = Json::parse(&text)
        .and_then(|json| json.at(&["results"]).items().iter().map(Timing::from_json).collect::<Option<Vec<_>>>());
    all.ok_or_else(|| {
        format!("`{}` isn't something that `luajoon bench --save` wrote; delete it and save again\n", path.display())
    })
}

fn save(entry: &Path, new: &[Timing], old: &[Timing], asked: Option<&str>) -> Result<(), String> {
    // With `--lua`, what was saved for the other Luas still holds.
    let kept = old.iter().filter(|t| asked.is_some_and(|lua| lua != t.lua));
    let lines: Vec<String> = new.iter().chain(kept).map(|t| t.json().to_string()).collect();
    let text = format!("{{\"results\":[\n{}\n]}}\n", lines.join(",\n"));
    let path = saved_path(entry);
    std::fs::write(&path, text).map_err(|e| format!("can't write `{}`: {e}\n", path.display()))
}

/// The Luas to measure on, as what to call them and the command.
fn luas(asked: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let works = |command: &&str| {
        let mut command = interpreter(command);
        command.arg("-v").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command.status().is_ok()
    };
    let found: Vec<(String, String)> = match asked {
        Some(lua) => Some(lua).filter(works).map(|lua| (lua.to_string(), lua.to_string())).into_iter().collect(),
        None => LUAS
            .iter()
            .filter_map(|(name, all)| all.iter().copied().find(works).map(|c| (name.to_string(), c.to_string())))
            .collect(),
    };
    if found.is_empty() {
        return Err(no_lua(asked));
    }
    Ok(found)
}

/// Run a program once, and add what it measured.
fn run_once(entry: &Path, lua: &(String, String), out: &mut Vec<Timing>) -> Result<(), String> {
    let program = prepare(entry)?;
    let results = program.with_extension("txt");
    let mut command = interpreter(&lua.1);
    command.arg(&program).env("LUAJOON_BENCH", &results);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let ended = command.spawn().map_err(|e| {
        let _ = std::fs::remove_file(&program);
        format!("can't run `{}`: {e}\n", lua.1)
    });
    let ended = ended.and_then(|child| finish(child, LIMIT));
    let text = read(&results).unwrap_or_default();
    let _ = std::fs::remove_file(&results);
    let (status, printed, problem) = ended?;
    if !status.success() {
        return Err(format!("{printed}{problem}it failed on {}\n", lua.0));
    }
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let mut number = || parts.next()?.parse::<f64>().ok();
        let (Some(relative), Some(unit)) = (number(), number()) else { continue };
        let Some(name) = parts.next() else { continue };
        match out.iter_mut().find(|t| t.name == name && t.lua == lua.0) {
            Some(t) => {
                t.relative.push(relative);
                t.unit = t.unit.min(unit);
            }
            None => out.push(Timing { name: name.into(), lua: lua.0.clone(), relative: vec![relative], unit }),
        }
    }
    if text.is_empty() {
        return Err("it measures nothing; call `bench` from \"luajoon.bench\"\n".to_string());
    }
    Ok(())
}

/// Run a program as often as it takes. The Luas take turns, so that a moment in which
/// the machine is busy doesn't fall on one of them alone.
fn measure(entry: &Path, luas: &[(String, String)]) -> Result<Vec<Timing>, String> {
    let mut out = Vec::new();
    for _ in 0..RUNS {
        for lua in luas {
            run_once(entry, lua, &mut out)?;
        }
    }
    // Next to each other, the Luas are easy to compare.
    // One speed for all, at which the machine is least disturbed.
    for (lua, _) in luas {
        let all = || out.iter().filter(|t| t.lua == *lua);
        let unit = all().map(|t| t.unit).fold(f64::INFINITY, f64::min);
        out.iter_mut().filter(|t| t.lua == *lua).for_each(|t| t.unit = unit);
    }
    let names: Vec<String> = out.iter().map(|t| t.name.clone()).collect();
    out.sort_by_key(|t| names.iter().position(|n| *n == t.name));
    Ok(out)
}

/// A time with three digits, such as `12.3 µs`.
fn show(seconds: f64) -> String {
    // Rounding must not give `1000 ns`.
    let (size, unit) = [(1e-9, "ns"), (1e-6, "µs"), (1e-3, "ms")]
        .into_iter()
        .find(|(size, _)| seconds / size < 999.5)
        .unwrap_or((1.0, "s"));
    let n = seconds / size;
    let digits = if n < 9.995 {
        2
    } else if n < 99.95 {
        1
    } else {
        0
    };
    format!("{n:.digits$} {unit}")
}

/// How the results of one program look, one line for each.
fn table(new: &[Timing], old: &[Timing]) -> String {
    let width = |texts: &mut dyn Iterator<Item = &String>| texts.map(|t| t.chars().count()).max().unwrap_or(0);
    let names = width(&mut new.iter().map(|t| &t.name));
    let luas = width(&mut new.iter().map(|t| &t.lua));
    let mut out = String::new();
    for (i, t) in new.iter().enumerate() {
        let name = if i > 0 && new[i - 1].name == t.name { "" } else { &t.name };
        let middle = t.median() * t.unit;
        let spread = t.spread() * 100.0;
        let mut line = format!("  {name:names$}  {:luas$}  {:>7} ±{spread:.0}%", t.lua, show(middle));
        if let Some(before) = t.among(old) {
            // At today's speed of the machine, so that the two compare.
            let was = before.median() * t.unit;
            line = format!("{line:<w$}  ", w = names + luas + 21);
            line += &match t.change(before) {
                "faster" => format!("{:.2}x faster", was / middle),
                "slower" => format!("{:.2}x slower", middle / was),
                _ => "no clear change".to_string(),
            };
            line += &format!(" (was {})", show(was));
        }
        if middle < 1e-9 {
            line += "  too fast to be real: LuaJIT saw that every call does the same, so vary the input";
        }
        out += &line;
        out.push('\n');
    }
    out
}

pub fn bench(options: &Options) -> ExitCode {
    let mut files = Vec::new();
    for path in &options.paths {
        let path = Path::new(path);
        if path.is_dir() {
            find(path, |name| name == "bench.joon" || name.ends_with("_bench.joon"), &mut files);
        } else {
            files.push(path.to_path_buf());
        }
    }
    if files.is_empty() {
        eprintln!("error: there are no files called `bench.joon` or `..._bench.joon` here");
        return ExitCode::from(2);
    }
    let luas = match luas(options.lua) {
        Ok(luas) => luas,
        Err(text) => {
            eprintln!("{text}");
            return ExitCode::FAILURE;
        }
    };
    let (mut results, mut problems) = (Vec::new(), Vec::new());
    let mut compared = false;
    for file in &files {
        let file = file.strip_prefix(".").unwrap_or(file);
        let done = saved(file).and_then(|old| {
            let new = measure(file, &luas)?;
            if options.save {
                save(file, &new, &old, options.lua)?;
            }
            Ok((new, old))
        });
        let name = file.display().to_string();
        match done {
            Ok((new, old)) => {
                compared |= !old.is_empty();
                if !options.json {
                    println!("{name}\n{}", table(&new, &old));
                }
                results.extend(new.iter().map(|t| {
                    let old = t.among(&old);
                    object! {
                        "file" => name.as_str(),
                        "name" => t.name.as_str(),
                        "lua" => t.lua.as_str(),
                        "seconds" => Json::Num(t.median() * t.unit),
                        "low" => Json::Num(t.low() * t.unit),
                        "high" => Json::Num(t.high() * t.unit),
                        "saved" => old.map_or(Json::Null, |o| Json::Num(o.median() * t.unit)),
                        "change" => old.map_or(Json::Null, |o| t.change(o).into()),
                    }
                }));
            }
            Err(problem) => {
                if !options.json {
                    println!("FAILED  {name}");
                    problem.lines().for_each(|l| println!("{}", format!("  {l}").trim_end()));
                    println!();
                }
                problems.push(object! { "file" => name, "message" => problem.trim_end() });
            }
        }
    }
    let ok = problems.is_empty();
    if options.json {
        println!("{}", object! { "ok" => ok, "results" => results, "problems" => problems });
    } else if options.save && !results.is_empty() {
        println!("Saved. The next `luajoon bench` compares with this.");
    } else if !compared && !results.is_empty() {
        println!("`luajoon bench --save` keeps results to compare the next ones with.");
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(relative: &[f64]) -> Timing {
        Timing { name: "a".into(), lua: "luajit".into(), relative: relative.to_vec(), unit: f64::INFINITY }
    }

    #[test]
    fn tells_changes_from_noise() {
        let runs = [10.0, 10.1, 10.2, 10.3, 10.4, 10.5, 10.6, 10.7, 10.8, 14.0];
        let times = |by: f64| timing(&runs.map(|s| s * by));
        assert_eq!(times(1.0).change(&times(1.0)), "same");
        // One run as slow as before is no reason to doubt the others.
        assert_eq!(times(0.8).change(&times(1.0)), "faster");
        assert_eq!(times(1.25).change(&times(1.0)), "slower");
        // Sure, but too little to matter.
        assert_eq!(timing(&[1.02; 10]).change(&timing(&[1.0; 10])), "same");
        // A few runs can't show anything.
        assert_eq!(timing(&[1.0, 1.0]).change(&timing(&[2.0, 2.0])), "same");
        assert!(times(1.0).spread() < 0.05);
    }

    #[test]
    fn shows_times() {
        let shown = [2.5e-10, 1.234e-8, 9.996e-7, 0.0123, 2.0].map(show);
        assert_eq!(shown, ["0.25 ns", "12.3 ns", "1.00 µs", "12.3 ms", "2.00 s"]);
    }

    #[test]
    fn reads_what_it_saved() {
        let t = timing(&[1.5e-9, 2e-7]);
        assert_eq!(Json::parse(&t.json().to_string()).as_ref().and_then(Timing::from_json), Some(t));
    }
}
