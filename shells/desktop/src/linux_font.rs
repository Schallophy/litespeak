//! Resolve desktop font families once, before opening the first window.

use std::{env, fs, path::PathBuf, process::Command, sync::OnceLock};

pub(crate) fn family() -> Option<&'static str> {
    static FAMILY: OnceLock<Option<String>> = OnceLock::new();
    FAMILY
        .get_or_init(|| resolve_family(FontRole::Interface))
        .as_deref()
}

pub(crate) fn mono_family() -> Option<&'static str> {
    static FAMILY: OnceLock<Option<String>> = OnceLock::new();
    FAMILY
        .get_or_init(|| resolve_family(FontRole::Monospace))
        .as_deref()
}

#[derive(Clone, Copy)]
enum FontRole {
    Interface,
    Monospace,
}

fn resolve_family(role: FontRole) -> Option<String> {
    let configured = desktop_family(role).or_else(|| match role {
        FontRole::Interface => gtk_family(),
        FontRole::Monospace => None,
    });
    let pattern = match (role, configured.as_deref()) {
        (FontRole::Interface, family) => family.unwrap_or("sans-serif").to_owned(),
        (FontRole::Monospace, Some(family)) => format!("{family},monospace"),
        (FontRole::Monospace, None) => "monospace".to_owned(),
    };
    output("fc-match", &["--format", "%{family[0]}", "--", &pattern]).or(configured)
}

fn desktop_family(role: FontRole) -> Option<String> {
    let (gsettings_key, kde_key, xfce_path) = match role {
        FontRole::Interface => ("font-name", "font", "/Gtk/FontName"),
        FontRole::Monospace => ("monospace-font-name", "fixed", "/Gtk/MonospaceFontName"),
    };
    let desktop = env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| env::var("XDG_SESSION_DESKTOP").ok())?;
    for name in desktop.to_ascii_lowercase().split(':') {
        let schema = match name {
            "kde" | "plasma" => return kde_family(kde_key),
            "xfce" | "xfce4" => {
                return output("xfconf-query", &["-c", "xsettings", "-p", xfce_path])
                    .and_then(|value| gtk_description_family(&value).map(str::to_owned));
            }
            "gnome" | "gnome-classic" | "unity" => "org.gnome.desktop.interface",
            "cinnamon" | "x-cinnamon" => "org.cinnamon.desktop.interface",
            "mate" => "org.mate.interface",
            _ => continue,
        };
        return output("gsettings", &["get", schema, gsettings_key])
            .and_then(|value| gtk_description_family(&value).map(str::to_owned));
    }
    None
}

fn kde_family(key: &str) -> Option<String> {
    for command in ["kreadconfig6", "kreadconfig5"] {
        if let Some(font) = output(
            command,
            &["--file", "kdeglobals", "--group", "General", "--key", key],
        ) {
            return nonempty(font.split(',').next()?).map(str::to_owned);
        }
    }
    let config = fs::read_to_string(config_home()?.join("kdeglobals")).ok()?;
    nonempty(ini_value(&config, "General", key)?.split(',').next()?).map(str::to_owned)
}

fn gtk_family() -> Option<String> {
    let default_dirs = std::ffi::OsStr::new("/etc/xdg");
    let system_dirs = env::var_os("XDG_CONFIG_DIRS");
    let dirs = config_home().into_iter().chain(env::split_paths(
        system_dirs
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or(default_dirs),
    ));
    for dir in dirs {
        for version in ["gtk-4.0", "gtk-3.0"] {
            if let Ok(config) = fs::read_to_string(dir.join(version).join("settings.ini"))
                && let Some(family) =
                    ini_value(&config, "Settings", "gtk-font-name").and_then(gtk_description_family)
            {
                return Some(family.to_owned());
            }
        }
    }
    None
}

fn config_home() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

fn gtk_description_family(description: &str) -> Option<&str> {
    let description = description.trim().trim_matches(['\'', '"']).trim();
    let family = match description.rsplit_once(char::is_whitespace) {
        Some((family, size)) if size.trim_end_matches("px").parse::<f32>().is_ok() => family,
        _ => description,
    };
    nonempty(family)
}

fn ini_value<'a>(config: &'a str, group: &str, key: &str) -> Option<&'a str> {
    let mut in_group = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
                == Some(group);
        } else if in_group
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return nonempty(value);
        }
    }
    None
}

fn output(command: &str, args: &[&str]) -> Option<String> {
    let result = Command::new(command).args(args).output().ok()?;
    if !result.status.success() {
        return None;
    }
    nonempty(std::str::from_utf8(&result.stdout).ok()?).map(str::to_owned)
}

fn nonempty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_families_without_inheriting_desktop_font_sizes() {
        let gtk = "[Settings]\ngtk-font-name = Noto Sans CJK SC 10.5\n";
        assert_eq!(
            ini_value(gtk, "Settings", "gtk-font-name").and_then(gtk_description_family),
            Some("Noto Sans CJK SC")
        );
        assert_eq!(
            gtk_description_family("'Adwaita Sans 11'"),
            Some("Adwaita Sans")
        );
        assert_eq!(gtk_description_family("'Fira Sans'"), Some("Fira Sans"));
        assert_eq!(gtk_description_family("''"), None);
        let kde = "[WM]\nfont=Wrong\n[General]\nfont=Noto Sans,10,-1,5,50,0,0,0,0,0";
        assert_eq!(
            ini_value(kde, "General", "font").and_then(|value| value.split(',').next()),
            Some("Noto Sans")
        );
    }
}
