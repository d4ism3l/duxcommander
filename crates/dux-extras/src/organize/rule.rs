//! La regla: a qué ficheros se aplica y qué propone hacer con ellos.

use std::path::{Component, Path, PathBuf};

use dux_core::glob::Mask;
use dux_core::{Category, category_for_ext};
use serde::{Deserialize, Serialize};

use crate::store::{self, LoadOutcome};
use crate::ExtrasError;

pub const MAX_RULES: usize = 500;
pub const MAX_CONDITIONS: usize = 32;
pub const MAX_TEXT_CHARS: usize = 1024;
pub const MAX_EXTENSIONS: usize = 256;
const MAX_TEMPLATE_SEGMENTS: usize = 16;
const MAX_VALUE_CHARS: usize = 100;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const VERSION: u32 = 1;
const DAY_SECS: i64 = 86_400;

/// Las variables que admite la plantilla de la carpeta de destino.
pub const TEMPLATE_VARS: [&str; 6] = ["name", "ext", "category", "year", "month", "day"];

/// Extensiones de instaladores y paquetes de programa. Van antes que la clasificación general
/// de `dux-core`, que cuenta varias de ellas como comprimidos.
const INSTALLER_EXTS: [&str; 16] = ["exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "deb", "rpm", "appimage", "flatpak", "flatpakref", "snap", "dmg", "pkg", "apk", "run"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileCategory {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Installer,
    Code,
    Other,
}

impl FileCategory {
    pub const ALL: [FileCategory; 8] =
        [FileCategory::Image, FileCategory::Video, FileCategory::Audio, FileCategory::Document, FileCategory::Archive, FileCategory::Installer, FileCategory::Code, FileCategory::Other];

    pub fn as_str(self) -> &'static str {
        match self {
            FileCategory::Image => "image",
            FileCategory::Video => "video",
            FileCategory::Audio => "audio",
            FileCategory::Document => "document",
            FileCategory::Archive => "archive",
            FileCategory::Installer => "installer",
            FileCategory::Code => "code",
            FileCategory::Other => "other",
        }
    }

    /// Nombre de carpeta al que se expande `{category}` si la aplicación no da uno traducido.
    pub fn default_label(self) -> &'static str {
        match self {
            FileCategory::Image => "Images",
            FileCategory::Video => "Videos",
            FileCategory::Audio => "Audio",
            FileCategory::Document => "Documents",
            FileCategory::Archive => "Archives",
            FileCategory::Installer => "Installers",
            FileCategory::Code => "Code",
            FileCategory::Other => "Other",
        }
    }
}

/// La extensión de un nombre sin el punto (`""` si no tiene); `.gitignore` y `nombre.` no tienen.
pub fn ext_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[i + 1..],
        _ => "",
    }
}

/// El nombre sin su extensión.
pub fn stem_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[..i],
        _ => name,
    }
}

pub fn category_of(name: &str) -> FileCategory {
    let ext = ext_of(name).to_lowercase();
    if INSTALLER_EXTS.contains(&ext.as_str()) {
        return FileCategory::Installer;
    }
    match category_for_ext(&ext) {
        Category::Image => FileCategory::Image,
        Category::Video => FileCategory::Video,
        Category::Audio => FileCategory::Audio,
        Category::Archive => FileCategory::Archive,
        Category::Code => FileCategory::Code,
        Category::Document | Category::Spreadsheet | Category::Pdf | Category::Text => FileCategory::Document,
        Category::Executable => FileCategory::Installer,
        Category::Folder | Category::Other => FileCategory::Other,
    }
}

/// Una entrada de una lista de extensiones tal como se teclea: `JPG`, `.jpg` y `*.jpg` son `jpg`.
fn clean_ext(raw: &str) -> String {
    raw.trim().trim_start_matches('*').trim_start_matches('.').to_lowercase()
}

/// ¿Tienen que cumplirse todas las condiciones o basta una?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Join {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cmp {
    Greater,
    Less,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Condition {
    /// Máscara con `*` y `?`, varias separadas por `;`, sin distinguir mayúsculas.
    NameMask { mask: String },
    NameContains { text: String },
    /// Extensiones sin punto.
    Extension { list: Vec<String> },
    Category { categories: Vec<FileCategory> },
    Size { cmp: Cmp, bytes: u64 },
    /// La fecha de modificación es de hace más (o menos) de `days` días.
    Age { cmp: Cmp, days: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// A una carpeta dada por una plantilla, relativa a la carpeta que se organiza:
    /// `{category}/{year}-{month}`. El fichero conserva su nombre.
    MoveTo { template: String },
    /// Ponerle una etiqueta de `crate::tags`.
    Tag { tag: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: u32,
    pub name: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub join: Join,
    pub conditions: Vec<Condition>,
    pub action: Action,
}

fn enabled_by_default() -> bool {
    true
}

/// Por qué una regla no se puede usar tal como está.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleProblem {
    /// Una regla sin condiciones se aplicaría a todo: no se admite.
    NoConditions,
    TooManyConditions,
    EmptyCondition,
    TextTooLong,
    EmptyTemplate,
    UnknownVariable,
    BadTemplate,
    /// La plantilla contiene `..`.
    DestinationEscapes,
    UnknownTag,
}

impl RuleProblem {
    pub fn code(self) -> &'static str {
        match self {
            RuleProblem::NoConditions => "rule_no_conditions",
            RuleProblem::TooManyConditions => "rule_too_many_conditions",
            RuleProblem::EmptyCondition => "rule_empty_condition",
            RuleProblem::TextTooLong => "rule_text_too_long",
            RuleProblem::EmptyTemplate => "rule_empty_template",
            RuleProblem::UnknownVariable => "rule_unknown_variable",
            RuleProblem::BadTemplate => "rule_bad_template",
            RuleProblem::DestinationEscapes => "rule_destination_escapes",
            RuleProblem::UnknownTag => "rule_unknown_tag",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Var {
    Name,
    Ext,
    Category,
    Year,
    Month,
    Day,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Part {
    Lit(String),
    Var(Var),
}

/// Una plantilla ya troceada en carpetas. El troceo se hace antes de sustituir las variables,
/// así un valor nunca puede añadir un separador ni un `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Template {
    /// Raíz de una plantilla absoluta (`/`, `C:\`); `None` si es relativa.
    pub base: Option<PathBuf>,
    pub segments: Vec<Vec<Part>>,
}

impl Template {
    pub fn uses_date(&self) -> bool {
        self.segments.iter().flatten().any(|p| matches!(p, Part::Var(Var::Year | Var::Month | Var::Day)))
    }
}

const FORBIDDEN: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
const RESERVED: [&str; 22] =
    ["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9"];

/// Un nombre de carpeta que se puede crear en cualquiera de las plataformas y que no es oculto.
pub(crate) fn valid_segment(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
        && !name.chars().any(|c| c.is_control() || FORBIDDEN.contains(&c))
        && !RESERVED.contains(&name.split('.').next().unwrap_or("").to_lowercase().as_str())
}

/// Un valor (nombre, extensión, categoría) en forma que cabe en un nombre de carpeta.
pub(crate) fn clean_value(value: &str) -> String {
    let cleaned: String = value.chars().take(MAX_VALUE_CHARS).map(|c| if c.is_control() || FORBIDDEN.contains(&c) { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').trim_end();
    match cleaned.strip_prefix('.') {
        _ if cleaned.is_empty() => "_".to_owned(),
        Some(rest) => format!("_{rest}"),
        None => cleaned.to_owned(),
    }
}

fn parse_segment(text: &str) -> Result<Vec<Part>, RuleProblem> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(open) = rest.find('{') else {
            parts.push(Part::Lit(rest.to_owned()));
            break;
        };
        if open > 0 {
            parts.push(Part::Lit(rest[..open].to_owned()));
        }
        let close = rest[open..].find('}').ok_or(RuleProblem::BadTemplate)? + open;
        parts.push(Part::Var(match &rest[open + 1..close] {
            "name" => Var::Name,
            "ext" => Var::Ext,
            "category" => Var::Category,
            "year" => Var::Year,
            "month" => Var::Month,
            "day" => Var::Day,
            _ => return Err(RuleProblem::UnknownVariable),
        }));
        rest = &rest[close + 1..];
    }
    let sample: String = parts.iter().map(|p| if let Part::Lit(lit) = p { lit.as_str() } else { "x" }).collect();
    if sample.contains('}') || !valid_segment(&sample) {
        return Err(RuleProblem::BadTemplate);
    }
    Ok(parts)
}

pub(crate) fn parse_template(text: &str) -> Result<Template, RuleProblem> {
    let text = text.trim();
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(RuleProblem::TextTooLong);
    }
    let mut base = None;
    let mut names: Vec<&str> = Vec::new();
    if Path::new(text).is_absolute() {
        let mut root = PathBuf::new();
        for part in Path::new(text).components() {
            match part {
                Component::Prefix(_) | Component::RootDir => root.push(part.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => return Err(RuleProblem::DestinationEscapes),
                Component::Normal(name) => names.push(name.to_str().ok_or(RuleProblem::BadTemplate)?),
            }
        }
        base = Some(root);
    } else {
        if text.starts_with(['/', '\\']) {
            return Err(RuleProblem::BadTemplate);
        }
        for name in text.split(['/', '\\']) {
            match name {
                "" | "." => {}
                ".." => return Err(RuleProblem::DestinationEscapes),
                name => names.push(name),
            }
        }
    }
    if names.is_empty() {
        return Err(RuleProblem::EmptyTemplate);
    }
    if names.len() > MAX_TEMPLATE_SEGMENTS {
        return Err(RuleProblem::BadTemplate);
    }
    let segments = names.into_iter().map(parse_segment).collect::<Result<_, _>>()?;
    Ok(Template { base, segments })
}

impl Condition {
    fn check(&self) -> Result<(), RuleProblem> {
        let long = |text: &str| text.chars().count() > MAX_TEXT_CHARS;
        match self {
            Condition::NameMask { mask } if long(mask) => Err(RuleProblem::TextTooLong),
            Condition::NameMask { mask } if Mask::parse(mask).is_none() => Err(RuleProblem::EmptyCondition),
            Condition::NameContains { text } if long(text) => Err(RuleProblem::TextTooLong),
            Condition::NameContains { text } if text.trim().is_empty() => Err(RuleProblem::EmptyCondition),
            Condition::Extension { list } if list.len() > MAX_EXTENSIONS || list.iter().any(|e| long(e)) => Err(RuleProblem::TextTooLong),
            Condition::Extension { list } if list.iter().all(|e| clean_ext(e).is_empty()) => Err(RuleProblem::EmptyCondition),
            Condition::Category { categories } if categories.is_empty() => Err(RuleProblem::EmptyCondition),
            _ => Ok(()),
        }
    }
}

/// Lo que las reglas ven de un fichero.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Subject<'a> {
    pub name: &'a str,
    pub size: u64,
    pub modified: Option<i64>,
    pub now: i64,
}

/// Una condición lista para aplicarse muchas veces (la máscara ya analizada, textos en minúsculas).
pub(crate) enum Matcher {
    Mask(Mask),
    Contains(String),
    Extension(Vec<String>),
    Category(Vec<FileCategory>),
    Size(Cmp, u64),
    Age(Cmp, u32),
    Never,
}

impl Matcher {
    fn new(condition: &Condition) -> Self {
        match condition {
            Condition::NameMask { mask } => Mask::parse(mask).map(Matcher::Mask).unwrap_or(Matcher::Never),
            Condition::NameContains { text } => Matcher::Contains(text.trim().to_lowercase()),
            Condition::Extension { list } => Matcher::Extension(list.iter().map(|e| clean_ext(e)).filter(|e| !e.is_empty()).collect()),
            Condition::Category { categories } => Matcher::Category(categories.clone()),
            Condition::Size { cmp, bytes } => Matcher::Size(*cmp, *bytes),
            Condition::Age { cmp, days } => Matcher::Age(*cmp, *days),
        }
    }

    fn matches(&self, file: &Subject) -> bool {
        match self {
            Matcher::Mask(mask) => mask.matches(file.name),
            Matcher::Contains(text) => !text.is_empty() && file.name.to_lowercase().contains(text),
            Matcher::Extension(list) => {
                let ext = ext_of(file.name).to_lowercase();
                !ext.is_empty() && list.contains(&ext)
            }
            Matcher::Category(categories) => categories.contains(&category_of(file.name)),
            Matcher::Size(Cmp::Greater, bytes) => file.size > *bytes,
            Matcher::Size(Cmp::Less, bytes) => file.size < *bytes,
            Matcher::Age(cmp, days) => file.modified.is_some_and(|modified| {
                let (age, limit) = (file.now.saturating_sub(modified), i64::from(*days) * DAY_SECS);
                if *cmp == Cmp::Greater { age > limit } else { age < limit }
            }),
            Matcher::Never => false,
        }
    }
}

pub(crate) struct Compiled<'a> {
    pub rule: &'a Rule,
    pub template: Option<Template>,
    matchers: Vec<Matcher>,
}

impl Compiled<'_> {
    pub fn matches(&self, file: &Subject) -> bool {
        match self.rule.join {
            Join::All => self.matchers.iter().all(|m| m.matches(file)),
            Join::Any => self.matchers.iter().any(|m| m.matches(file)),
        }
    }
}

impl Rule {
    /// Comprueba que la regla se puede usar: tiene condiciones con contenido y su plantilla es
    /// válida y no sale de la carpeta.
    pub fn check(&self) -> Result<(), RuleProblem> {
        self.compile().map(|_| ())
    }

    pub(crate) fn compile(&self) -> Result<Compiled<'_>, RuleProblem> {
        if self.name.chars().count() > MAX_TEXT_CHARS {
            return Err(RuleProblem::TextTooLong);
        }
        if self.conditions.is_empty() {
            return Err(RuleProblem::NoConditions);
        }
        if self.conditions.len() > MAX_CONDITIONS {
            return Err(RuleProblem::TooManyConditions);
        }
        self.conditions.iter().try_for_each(Condition::check)?;
        let template = match &self.action {
            Action::MoveTo { template } => Some(parse_template(template)?),
            Action::Tag { tag: 0 } => return Err(RuleProblem::UnknownTag),
            Action::Tag { .. } => None,
        };
        Ok(Compiled { rule: self, template, matchers: self.conditions.iter().map(Matcher::new).collect() })
    }

    /// ¿Se aplicaría la regla a un fichero con este nombre, tamaño y fecha (segundos desde
    /// 1970)? Una regla no válida no se aplica a nada.
    pub fn matches(&self, name: &str, size: u64, modified: Option<i64>, now: i64) -> bool {
        self.compile().is_ok_and(|compiled| compiled.matches(&Subject { name, size, modified, now }))
    }
}

/// Reglas de fábrica: una por tipo de fichero, cada una a la carpeta de su categoría.
pub fn factory_rules() -> Vec<Rule> {
    let by_category = [
        (FileCategory::Image, "Images"),
        (FileCategory::Document, "Documents"),
        (FileCategory::Video, "Videos"),
        (FileCategory::Audio, "Audio"),
        (FileCategory::Archive, "Archives"),
        (FileCategory::Installer, "Installers"),
    ];
    by_category
        .iter()
        .zip(1..)
        .map(|((category, name), id)| Rule {
            id,
            name: (*name).to_owned(),
            enabled: true,
            join: Join::All,
            conditions: vec![Condition::Category { categories: vec![*category] }],
            action: Action::MoveTo { template: "{category}".to_owned() },
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
struct RulesFile {
    version: u32,
    rules: Vec<Rule>,
}

/// El conjunto de reglas del usuario, en orden: la primera que se aplica a un fichero decide.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleSet {
    pub rules: Vec<Rule>,
}

impl RuleSet {
    pub fn factory() -> Self {
        Self { rules: factory_rules() }
    }

    /// Carga las reglas de `file`. Nunca falla: con un fichero ausente o corrupto no hay reglas
    /// (ni siquiera las de fábrica: eso lo decide la aplicación con el segundo valor). Se
    /// descartan las reglas con un id repetido y las que pasan de los topes de tamaño; las que
    /// tienen otro problema se conservan para que el usuario las corrija.
    pub fn load(file: &Path) -> (Self, LoadOutcome) {
        let data: RulesFile = match store::read_state(file, MAX_FILE_BYTES) {
            Ok(data) => data,
            Err(outcome) => return (Self::default(), outcome),
        };
        if data.version != VERSION {
            return (Self::default(), LoadOutcome::Corrupt { moved_to: store::quarantine(file) });
        }
        let total = data.rules.len();
        let mut rules: Vec<Rule> = Vec::new();
        for rule in data.rules {
            let oversized = matches!(rule.check(), Err(RuleProblem::TextTooLong | RuleProblem::TooManyConditions));
            if !oversized && rules.len() < MAX_RULES && rules.iter().all(|r| r.id != rule.id) {
                rules.push(rule);
            }
        }
        let dropped = total - rules.len();
        (Self { rules }, LoadOutcome::Loaded { dropped })
    }

    pub fn save(&self, file: &Path) -> Result<(), ExtrasError> {
        if self.rules.len() > MAX_RULES {
            return Err(ExtrasError::LimitExceeded);
        }
        store::write_state(file, &RulesFile { version: VERSION, rules: self.rules.clone() }, MAX_FILE_BYTES)
    }
}
