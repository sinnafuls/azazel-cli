//! Model metadata: context window, output limit, capabilities and prices.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

use flate2::read::DeflateDecoder;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};

use crate::types::{ModelRef, ThinkingLevel};

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cost {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub provider: String,
    pub id: String,
    /// What the model is called in lists, when that is more than its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub context_window: u64,
    pub max_output: u32,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
    /// The thinking levels the model accepts; empty means every level.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_levels: Vec<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    /// True while `context_window` and `max_output` are the placeholders of [`ModelInfo::unknown`]:
    /// a listing that names no window keeps it, and the router then takes a guess instead. It is
    /// written to the model cache so that the next session still knows the numbers are not real.
    #[serde(default, skip_serializing_if = "is_false")]
    pub limits_unknown: bool,
    /// Why the account cannot use this model although its provider lists it: it is not part of
    /// the plan. Lists to choose from leave it out; a request that names it in full is still sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl ModelInfo {
    /// Conservative metadata for a model the catalogue does not know.
    pub fn unknown(provider: &str, id: &str) -> Self {
        ModelInfo {
            provider: provider.to_string(),
            id: id.to_string(),
            name: None,
            context_window: 128_000,
            max_output: 8192,
            vision: false,
            reasoning: false,
            thinking_levels: Vec::new(),
            cost: None,
            limits_unknown: true,
            unavailable: None,
        }
    }

    pub fn key(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// The level a request for `wanted` is made at (see [`ThinkingLevel::nearest`]).
    pub fn thinking_level(&self, wanted: ThinkingLevel) -> ThinkingLevel {
        wanted.nearest(&self.thinking_levels)
    }
}

fn override_model(model: &mut ModelInfo, o: &ModelOverride) {
    if let Some(v) = &o.name {
        model.name = Some(v.clone());
    }
    if let Some(v) = o.context_window {
        model.context_window = v;
        model.limits_unknown = false;
    }
    if let Some(v) = o.max_output {
        model.max_output = v;
        model.limits_unknown = false;
    }
    if let Some(v) = o.vision {
        model.vision = v;
    }
    if let Some(levels) = &o.thinking_levels {
        model.thinking_levels = levels.clone();
        model.reasoning = levels.iter().any(|level| *level != ThinkingLevel::Off);
    }
    if let Some(v) = o.reasoning {
        model.reasoning = v;
    }
    if let Some(v) = o.cost {
        model.cost = Some(v);
    }
}

/// A model id without what differs between listings of one model: the namespace before the last
/// `/`, `:free`-style tags, `@region` suffixes and a trailing date or build number (`-1214`,
/// `-20251214`, `-2025-12-14`), lowercased. The rest is compared whole, so `gpt-5-mini` is not `gpt-5`.
fn base_id(id: &str) -> String {
    let id = id.rsplit('/').next().unwrap_or(id).to_lowercase();
    let id = id.split(['@', ':']).next().unwrap_or("");
    let digits = |s: &str, n: &[usize]| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let mut parts: Vec<&str> = id.split('-').collect();
    let n = parts.len();
    if n >= 4 && digits(parts[n - 3], &[4]) && digits(parts[n - 2], &[2]) && digits(parts[n - 1], &[2]) {
        parts.truncate(n - 3);
    } else if n >= 2 && digits(parts[n - 1], &[4, 6, 8]) {
        parts.truncate(n - 1);
    }
    parts.join("-")
}

/// A `[models."provider/id"]` config table, or one entry of a provider's `models:` list in
/// `models.yml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    /// The thinking levels the model accepts. Naming any makes the model a reasoning one unless
    /// `reasoning` says otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<ThinkingLevel>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// On-disk shape of the embedded snapshot and of `~/.azazel/cache/models.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct CatalogFile {
    pub models: Vec<ModelInfo>,
}

/// `catalog/models.json` as the build script deflated it. It is the largest piece of data in the
/// binary, and a fifth of its size this way.
static SNAPSHOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/models.json.deflate"));

/// The JSON of the snapshot compiled into the binary.
fn snapshot() -> std::io::Result<Vec<u8>> {
    let mut json = Vec::with_capacity(SNAPSHOT.len() * 8);
    DeflateDecoder::new(SNAPSHOT).read_to_end(&mut json)?;
    Ok(json)
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    models: HashMap<String, ModelInfo>,
    /// `provider/id` keys by [`base_id`], for [`Catalog::guess`]; rebuilt whenever `models` changes.
    by_base: HashMap<String, Vec<String>>,
}

impl Catalog {
    /// The snapshot compiled into the binary, inflated and read when it is asked for.
    pub fn embedded() -> Self {
        let mut catalog = Catalog::default();
        let file = snapshot().and_then(|json| Ok(serde_json::from_slice::<CatalogFile>(&json)?));
        match file {
            Ok(file) => catalog.merge(file.models),
            Err(e) => tracing::warn!("embedded model catalogue is invalid: {e}"),
        }
        catalog
    }

    /// Embedded snapshot, then the cache file when it exists and parses, then config overrides.
    pub fn load(cache_file: Option<&Path>, overrides: &BTreeMap<String, ModelOverride>) -> Self {
        let mut catalog = Catalog::embedded();
        if let Some(path) = cache_file
            && let Ok(text) = std::fs::read_to_string(path)
        {
            match serde_json::from_str::<CatalogFile>(&text) {
                Ok(file) => catalog.merge(file.models),
                Err(e) => tracing::warn!("ignoring {}: {e}", path.display()),
            }
        }
        catalog.apply_overrides(overrides);
        catalog
    }

    /// Later entries replace earlier ones with the same `provider/id`, except for the thinking
    /// levels: a provider's own model list never names them, so an entry that knows none keeps
    /// the levels the one it replaces knew.
    pub fn merge(&mut self, models: impl IntoIterator<Item = ModelInfo>) {
        for mut model in models {
            if model.thinking_levels.is_empty()
                && let Some(known) = self.models.get(&model.key())
            {
                model.thinking_levels = known.thinking_levels.clone();
            }
            self.models.insert(model.key(), model);
        }
        self.reindex();
    }

    fn reindex(&mut self) {
        self.by_base.clear();
        for (key, m) in &self.models {
            self.by_base.entry(base_id(&m.id)).or_default().push(key.clone());
        }
    }

    /// Keys are `provider/id`; an override for an unknown model starts from [`Catalog::guess`]
    /// (taken once every override that names a window is in, so those count), else from
    /// [`ModelInfo::unknown`].
    pub fn apply_overrides(&mut self, overrides: &BTreeMap<String, ModelOverride>) {
        let mut pending = BTreeSet::new();
        for (key, o) in overrides {
            let Some((provider, id)) = key.split_once('/') else {
                tracing::warn!("ignoring model override `{key}`: expected `provider/id`");
                continue;
            };
            let model = self.models.entry(key.clone()).or_insert_with(|| {
                if o.context_window.is_none() || o.max_output.is_none() {
                    pending.insert(key.clone());
                }
                ModelInfo::unknown(provider, id)
            });
            override_model(model, o);
        }
        self.reindex();
        for key in &pending {
            let Some((provider, id)) = key.split_once('/') else {
                continue;
            };
            if let Some(mut model) = self.derive(provider, id, &pending) {
                override_model(&mut model, &overrides[key]);
                self.models.insert(key.clone(), model);
            }
        }
        self.reindex();
    }

    /// The models the configuration names for `provider`, as the catalogue now describes them:
    /// what a provider lists besides whatever its own endpoint reports.
    pub fn declared(&self, overrides: &BTreeMap<String, ModelOverride>, provider: &str) -> Vec<ModelInfo> {
        overrides
            .keys()
            .filter_map(|key| key.split_once('/'))
            .filter(|(named, _)| *named == provider)
            .map(|(_, id)| self.get(provider, id))
            .collect()
    }

    /// What is known about a model: its entry, else [`Catalog::guess`], else [`ModelInfo::unknown`].
    pub fn get(&self, provider: &str, id: &str) -> ModelInfo {
        self.models
            .get(&format!("{provider}/{id}"))
            .cloned()
            .or_else(|| self.guess(provider, id))
            .unwrap_or_else(|| ModelInfo::unknown(provider, id))
    }

    /// For a model with no entry: the most conservative values of the same model under other
    /// ids (see [`base_id`]), such as another provider's listing. `None` when nothing matches.
    /// Prices are left out, as they differ per provider. A reseller's `deepseek-v4.1-flash-1214`
    /// gets the smallest window and output limit of the `deepseek-v4.1-flash` entries.
    pub fn guess(&self, provider: &str, id: &str) -> Option<ModelInfo> {
        if self.contains(provider, id) {
            return None;
        }
        self.derive(provider, id, &BTreeSet::new())
    }

    /// [`Catalog::guess`] without the check for an entry of its own, ignoring the keys in `skip`
    /// and the entry's own key.
    fn derive(&self, provider: &str, id: &str, skip: &BTreeSet<String>) -> Option<ModelInfo> {
        let own = format!("{provider}/{id}");
        let base = base_id(id);
        if base.is_empty() {
            return None;
        }
        let mut found = self
            .by_base
            .get(&base)?
            .iter()
            .filter(|key| **key != own && !skip.contains(*key))
            .filter_map(|key| self.models.get(key))
            .filter(|m| !m.limits_unknown && m.context_window > 0 && m.max_output > 0);
        let first = found.next()?;
        let mut info = ModelInfo::unknown(provider, id);
        info.context_window = first.context_window;
        info.max_output = first.max_output;
        info.vision = first.vision;
        info.reasoning = first.reasoning;
        info.thinking_levels = first.thinking_levels.clone();
        let mut restricted = !info.thinking_levels.is_empty();
        info.limits_unknown = false;
        for m in found {
            info.context_window = info.context_window.min(m.context_window);
            info.max_output = info.max_output.min(m.max_output);
            info.vision &= m.vision;
            info.reasoning &= m.reasoning;
            // An empty list means every level: it narrows nothing.
            if !m.thinking_levels.is_empty() {
                if restricted {
                    info.thinking_levels.retain(|l| m.thinking_levels.contains(l));
                } else {
                    info.thinking_levels = m.thinking_levels.clone();
                    restricted = true;
                }
            }
        }
        // Levels with nothing in common must not read as "every level".
        if restricted && info.thinking_levels.is_empty() {
            info.thinking_levels.push(ThinkingLevel::Off);
        }
        Some(info)
    }

    pub fn contains(&self, provider: &str, id: &str) -> bool {
        self.models.contains_key(&format!("{provider}/{id}"))
    }

    /// Models of one provider, sorted by id.
    pub fn for_provider(&self, provider: &str) -> Vec<&ModelInfo> {
        let mut models: Vec<&ModelInfo> = self.models.values().filter(|m| m.provider == provider).collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        models
    }

    /// The model a short or partial name means, among the models of `providers`: an exact id
    /// first, else the single best fuzzy match of `provider/id`. A trailing `:level` sets the
    /// thinking level. `Err` holds the best candidates when several match equally well, and is
    /// empty when nothing matches.
    pub fn find(&self, query: &str, providers: &[String]) -> Result<ModelRef, Vec<ModelRef>> {
        let query = query.trim();
        let (name, thinking) = match query.rsplit_once(':') {
            Some((name, suffix)) if !name.is_empty() => match suffix.parse::<ThinkingLevel>() {
                Ok(level) => (name, Some(level)),
                Err(_) => (query, None),
            },
            _ => (query, None),
        };
        let reference = |model: &ModelInfo| ModelRef {
            provider: model.provider.clone(),
            model: model.id.clone(),
            thinking,
        };
        let mut candidates: Vec<&ModelInfo> = self
            .models
            .values()
            .filter(|m| providers.contains(&m.provider))
            .collect();
        candidates.sort_by_key(|m| m.key());
        let available = |m: &&ModelInfo| m.unavailable.is_none();
        let mut exact: Vec<&ModelInfo> = candidates
            .iter()
            .copied()
            .filter(|m| m.id.eq_ignore_ascii_case(name))
            .collect();
        if exact.iter().any(available) {
            exact.retain(available);
        }
        match exact.as_slice() {
            [one] => return Ok(reference(one)),
            [] => {}
            many => return Err(many.iter().map(|m| reference(m)).collect()),
        }
        let pattern = Pattern::new(name, CaseMatching::Ignore, Normalization::Smart, AtomKind::Fuzzy);
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, &ModelInfo)> = candidates
            .into_iter()
            .filter(available)
            .filter_map(|m| {
                let key = m.key();
                pattern
                    .score(Utf32Str::new(&key, &mut buf), &mut matcher)
                    .map(|score| (score, m))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.key().cmp(&b.1.key())));
        match scored.as_slice() {
            [] => Err(Vec::new()),
            [(_, only)] => Ok(reference(only)),
            [(best, model), (next, _), ..] if best > next => Ok(reference(model)),
            tied => Err(tied.iter().take(5).map(|(_, m)| reference(m)).collect()),
        }
    }

    pub fn len(&self) -> usize {
        self.models.len()
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }
}

impl Catalog {
    /// Records `models` as what `provider` offers in `cache`, leaving every other provider's
    /// entries alone. A provider whose list only a login can fetch (a subscription backend) is
    /// written here after it answered; the next session starts from what it said.
    pub fn refresh_cache(cache: &Path, provider: &str, models: &[ModelInfo]) -> std::io::Result<()> {
        if let Some(dir) = cache.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::read_to_string(cache)
            .ok()
            .and_then(|text| serde_json::from_str::<CatalogFile>(&text).ok())
            .unwrap_or_default();
        file.models.retain(|model| model.provider != provider);
        file.models.extend(models.iter().cloned());
        let text = serde_json::to_string_pretty(&file)?;
        std::fs::write(cache, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_snapshot_is_the_catalogue_file_and_parses() {
        let json = snapshot().unwrap();
        let file = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/catalog/models.json")).unwrap();
        assert!(
            json == file,
            "the snapshot in the binary is not catalog/models.json"
        );
        serde_json::from_slice::<CatalogFile>(&json).unwrap();
        assert!(!Catalog::embedded().is_empty());
    }

    #[test]
    fn unknown_ids_borrow_the_smallest_values_of_the_same_model() {
        let mut catalog = Catalog::default();
        let mut model = |p: &str, id: &str, window: u64, vision: bool| {
            let mut m = ModelInfo::unknown(p, id);
            m.context_window = window;
            m.max_output = (window / 10) as u32;
            m.vision = vision;
            m.limits_unknown = false;
            m.cost = Some(Cost {
                input: 1.0,
                output: 2.0,
                cache_read: 0.0,
                cache_write: 0.0,
            });
            catalog.merge([m]);
        };
        model("a", "deepseek-v4.1-flash", 1_000_000, true);
        model("b", "vendor/deepseek-v4.1-flash:free", 200_000, false);
        model("c", "gpt-5", 400_000, true);
        let guessed = catalog.get("reseller", "deepseek-v4.1-flash-1214");
        assert_eq!((guessed.context_window, guessed.max_output), (200_000, 20_000));
        assert!(!guessed.vision && guessed.cost.is_none());
        assert!(!catalog.contains("reseller", "deepseek-v4.1-flash-1214"));
        assert_eq!(catalog.get("a", "deepseek-v4.1-flash").context_window, 1_000_000);
        assert_eq!(
            catalog
                .get("reseller", "deepseek-v4.1-flash-2025-12-14")
                .context_window,
            200_000
        );
        assert_eq!(
            catalog.get("reseller", "other-model-1214"),
            ModelInfo::unknown("reseller", "other-model-1214")
        );
        assert!(catalog.guess("reseller", "gpt-5-mini-0806").is_none());
        assert_eq!(catalog.get("reseller", "gpt-5-0806").context_window, 400_000);
        let overrides = BTreeMap::from([(
            "reseller/deepseek-v4.1-flash-1214".to_string(),
            ModelOverride {
                context_window: Some(64_000),
                ..Default::default()
            },
        )]);
        catalog.apply_overrides(&overrides);
        let overridden = catalog.get("reseller", "deepseek-v4.1-flash-1214");
        assert_eq!(
            (overridden.context_window, overridden.max_output),
            (64_000, 20_000)
        );
        // An entry with no limits does not drag the guess to zero.
        let mut empty = ModelInfo::unknown("d", "gpt-5");
        empty.context_window = 0;
        catalog.merge([empty]);
        assert_eq!(catalog.get("reseller", "gpt-5-0806").context_window, 400_000);
    }

    #[test]
    fn find_takes_an_exact_id_or_one_clear_fuzzy_match_and_lists_ties() {
        let mut catalog = Catalog::default();
        catalog.merge(
            [
                ("anthropic", "claude-fable-5"),
                ("anthropic", "claude-fable-5-1"),
                ("anthropic", "claude-sonnet-5"),
                ("openai", "gpt-6-sol"),
                ("other", "claude-fable-5"),
            ]
            .map(|(p, id)| ModelInfo::unknown(p, id)),
        );
        let usable = ["anthropic".to_string(), "openai".to_string()];
        let key = |r: ModelRef| r.to_string();
        assert_eq!(
            catalog.find("claude-fable-5", &usable).map(key),
            Ok("anthropic/claude-fable-5".into())
        );
        assert_eq!(
            catalog.find("sonnet", &usable).map(key),
            Ok("anthropic/claude-sonnet-5".into())
        );
        assert_eq!(
            catalog.find("SOL:high", &usable).map(key),
            Ok("openai/gpt-6-sol:high".into())
        );
        let tied = catalog.find("fable", &usable).unwrap_err();
        assert_eq!(
            tied.into_iter().map(key).collect::<Vec<_>>(),
            ["anthropic/claude-fable-5", "anthropic/claude-fable-5-1"]
        );
        assert_eq!(catalog.find("nothing-like-it", &usable), Err(Vec::new()));
        // Providers that cannot be used are not searched.
        assert_eq!(
            catalog.find("claude-fable-5", &["other".to_string()]).map(key),
            Ok("other/claude-fable-5".into())
        );
        // A model outside the plan is no match for a part of its name, only for all of it.
        let mut outside = ModelInfo::unknown("openai", "gpt-6-luna");
        outside.unavailable = Some("not included in your plan".to_string());
        catalog.merge([outside]);
        assert_eq!(
            catalog.find("gpt-6", &usable).map(key),
            Ok("openai/gpt-6-sol".into())
        );
        assert_eq!(
            catalog.find("gpt-6-luna", &usable).map(key),
            Ok("openai/gpt-6-luna".into())
        );
    }

    #[test]
    fn a_listing_without_thinking_levels_keeps_the_known_ones() {
        let mut known = ModelInfo::unknown("mock", "a");
        known.thinking_levels = vec![ThinkingLevel::Low, ThinkingLevel::High];
        let mut catalog = Catalog::default();
        catalog.merge([known]);
        // As a provider's own model list describes it: a larger window, no levels.
        let mut listed = ModelInfo::unknown("mock", "a");
        listed.context_window = 400_000;
        catalog.merge([listed]);
        let model = catalog.get("mock", "a");
        assert_eq!(model.context_window, 400_000);
        assert_eq!(model.thinking_levels, [ThinkingLevel::Low, ThinkingLevel::High]);
        // An entry that names levels replaces them.
        let mut named = ModelInfo::unknown("mock", "a");
        named.thinking_levels = vec![ThinkingLevel::Max];
        catalog.merge([named]);
        assert_eq!(catalog.get("mock", "a").thinking_levels, [ThinkingLevel::Max]);
    }

    #[test]
    fn later_layers_win_and_overrides_apply_per_field() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("models.json");
        let mut base = ModelInfo::unknown("mock", "a");
        base.context_window = 1000;
        base.vision = true;
        std::fs::write(
            &cache,
            serde_json::to_string(&CatalogFile { models: vec![base] }).unwrap(),
        )
        .unwrap();

        let mut overrides = BTreeMap::new();
        overrides.insert(
            "mock/a".to_string(),
            ModelOverride {
                max_output: Some(77),
                ..Default::default()
            },
        );
        overrides.insert(
            "mock/new".to_string(),
            ModelOverride {
                reasoning: Some(true),
                ..Default::default()
            },
        );

        let catalog = Catalog::load(Some(&cache), &overrides);
        let a = catalog.get("mock", "a");
        assert_eq!((a.context_window, a.max_output, a.vision), (1000, 77, true));
        let new = catalog.get("mock", "new");
        assert_eq!((new.context_window, new.reasoning), (128_000, true));
    }

    #[test]
    fn a_guess_sees_models_made_by_other_overrides() {
        let overrides = BTreeMap::from([
            (
                "a/base-model".to_string(),
                ModelOverride {
                    context_window: Some(50_000),
                    max_output: Some(5_000),
                    ..Default::default()
                },
            ),
            (
                "b/base-model-1214".to_string(),
                ModelOverride {
                    vision: Some(true),
                    ..Default::default()
                },
            ),
        ]);
        let catalog = Catalog::load(None, &overrides);
        let b = catalog.get("b", "base-model-1214");
        assert_eq!((b.context_window, b.max_output, b.vision), (50_000, 5_000, true));
    }

    #[test]
    fn a_guess_does_not_widen_thinking_levels() {
        use ThinkingLevel::{High, Low, Medium};
        let mut restricted = ModelInfo::unknown("a", "think-model");
        restricted.thinking_levels = vec![Low, High];
        let mut any = ModelInfo::unknown("b", "think-model");
        let mut other = ModelInfo::unknown("c", "think-model");
        other.thinking_levels = vec![Low, Medium];
        let mut catalog = Catalog::default();
        restricted.limits_unknown = false;
        any.limits_unknown = false;
        other.limits_unknown = false;
        catalog.merge([restricted, any]);
        assert_eq!(
            catalog.guess("d", "think-model").unwrap().thinking_levels,
            vec![Low, High]
        );
        catalog.merge([other]);
        assert_eq!(
            catalog.guess("d", "think-model").unwrap().thinking_levels,
            vec![Low]
        );
    }

    #[test]
    fn a_configured_model_gets_its_name_and_thinking_levels_and_is_listed_for_its_provider() {
        use ThinkingLevel::{High, Low, Max, Medium, Minimal, Off, Xhigh};
        let overrides = BTreeMap::from([
            (
                "mock/thinker".to_string(),
                ModelOverride {
                    name: Some("Thinker".into()),
                    thinking_levels: Some(vec![Low, High]),
                    ..Default::default()
                },
            ),
            ("other/x".to_string(), ModelOverride::default()),
        ]);
        let mut catalog = Catalog::default();
        catalog.apply_overrides(&overrides);

        let thinker = catalog.get("mock", "thinker");
        assert_eq!(thinker.name.as_deref(), Some("Thinker"));
        // Naming levels says the model reasons.
        assert!(thinker.reasoning);
        // A level it does not take becomes the nearest one below, else the lowest above.
        let asked: Vec<ThinkingLevel> = [Off, Minimal, Low, Medium, High, Xhigh, Max]
            .into_iter()
            .map(|level| thinker.thinking_level(level))
            .collect();
        assert_eq!(asked, [Off, Low, Low, Low, High, High, High]);
        // A model that names no levels takes them all.
        assert_eq!(catalog.get("other", "x").thinking_level(Xhigh), Xhigh);

        let declared: Vec<String> = catalog
            .declared(&overrides, "mock")
            .into_iter()
            .map(|model| model.key())
            .collect();
        assert_eq!(declared, ["mock/thinker"]);
    }

    #[test]
    fn placeholder_limits_survive_the_cache_and_are_not_guess_sources() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("models.json");
        let mut real = ModelInfo::unknown("a", "base-model");
        real.context_window = 200_000;
        real.max_output = 20_000;
        real.limits_unknown = false;
        Catalog::refresh_cache(&cache, "a", &[real]).unwrap();
        Catalog::refresh_cache(&cache, "b", &[ModelInfo::unknown("b", "base-model-1214")]).unwrap();

        let catalog = Catalog::load(Some(&cache), &BTreeMap::new());
        assert!(catalog.get("b", "base-model-1214").limits_unknown);
        assert!(!catalog.get("a", "base-model").limits_unknown);
        // Only the placeholder entry carries the base name besides `a`'s real one.
        let guess = catalog.guess("c", "base-model-0101").unwrap();
        assert_eq!((guess.context_window, guess.max_output), (200_000, 20_000));

        let mut only = Catalog::default();
        only.merge([ModelInfo::unknown("b", "other-model-1214")]);
        assert!(only.guess("c", "other-model-0101").is_none());
    }
}
