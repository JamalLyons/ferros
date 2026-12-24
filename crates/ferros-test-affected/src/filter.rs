//! Sets of tests that `cargo nextest -E` and this tool understand the same way.

use std::collections::{BTreeMap, BTreeSet};

use crate::map::{Test, TestSet};

/// The package whose tests are the integration suite.
const INTEGRATION: &str = "ferros-tests";
const NATIVE: &str = "ferros-tests::native";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Filter
{
    Package(String),
    /// A nextest binary id.
    Binary(String),
    /// The tests of a module of a binary.
    Module(String, String),
    /// Modules of `crates/ferros-tests/tests/native`; `name*` is every module that starts so.
    Areas(Vec<String>),
    /// Every other module of it.
    NotAreas(Vec<String>),
    /// The tests of a package whose function has this name, in whatever module.
    Function(String, String),
}

impl Test
{
    pub fn package(&self) -> &str
    {
        self.binary.split("::").next().unwrap_or_default()
    }

    /// Whether `just test-integration` runs it, not `just test`.
    pub fn is_integration(&self) -> bool
    {
        self.package() == INTEGRATION
    }
}

fn in_areas(name: &str, areas: &[String]) -> bool
{
    let module = name.split("::").next().unwrap_or_default();
    areas.iter().any(|area| match area.strip_suffix('*') {
        Some(prefix) => module.starts_with(prefix),
        None => name.strip_prefix(area.as_str()).is_some_and(|rest| rest.starts_with("::")),
    })
}

impl Filter
{
    pub fn matches(&self, test: &Test) -> bool
    {
        match self {
            Self::Package(package) => test.package() == package,
            Self::Binary(binary) => test.binary == *binary,
            Self::Module(binary, module) => {
                test.binary == *binary
                    && test
                        .name
                        .strip_prefix(module.as_str())
                        .is_some_and(|rest| rest.starts_with("::"))
            }
            Self::Areas(areas) => test.binary == NATIVE && in_areas(&test.name, areas),
            Self::NotAreas(areas) => test.binary == NATIVE && !in_areas(&test.name, areas),
            Self::Function(package, function) => {
                test.package() == package && test.name.rsplit("::").next() == Some(function.as_str())
            }
        }
    }

    fn is_integration(&self) -> bool
    {
        match self {
            Self::Package(name) | Self::Binary(name) | Self::Module(name, _) | Self::Function(name, _) => {
                name.split("::").next() == Some(INTEGRATION)
            }
            Self::Areas(_) | Self::NotAreas(_) => true,
        }
    }

    fn render(&self) -> String
    {
        let areas = |areas: &[String]| areas.iter().map(|area| area.replace('*', ".*")).collect::<Vec<_>>().join("|");
        match self {
            Self::Package(package) => format!("package(={package})"),
            Self::Binary(binary) => format!("binary_id(={binary})"),
            Self::Module(binary, module) => format!("(binary_id(={binary}) & test(/^{module}::/))"),
            Self::Areas(names) => format!("(binary_id(={NATIVE}) & test(/^({})::/))", areas(names)),
            Self::NotAreas(names) => format!("(binary_id(={NATIVE}) & not test(/^({})::/))", areas(names)),
            Self::Function(package, function) => format!("(package(={package}) & test(/(^|::){function}$/))"),
        }
    }
}

/// The filtersets for `just test` and `just test-integration`; `None` runs nothing.
pub fn render(filters: &BTreeSet<Filter>, tests: &[Test], chosen: &TestSet) -> (Option<String>, Option<String>)
{
    let (mut unit, mut integration) = (Vec::new(), Vec::new());
    for filter in filters {
        if filter.is_integration() {
            &mut integration
        } else {
            &mut unit
        }
        .push(filter.render());
    }
    // By binary and, in `native`, by area: how many tests there are, and the chosen ones a
    // filter does not already have.
    let mut groups: BTreeMap<(&str, &str), (usize, usize, Vec<&str>)> = BTreeMap::new();
    for (number, test) in tests.iter().enumerate() {
        let area = if test.binary == NATIVE {
            test.name.split("::").next().unwrap_or_default()
        } else {
            ""
        };
        let (all, taken, names) = groups.entry((&test.binary, area)).or_default();
        *all += 1;
        *taken += usize::from(chosen.contains(number));
        if chosen.contains(number) && !filters.iter().any(|filter| filter.matches(test)) {
            names.push(&test.name);
        }
    }
    let mut whole: Vec<String> = Vec::new();
    for ((binary, area), (all, taken, names)) in groups {
        if names.is_empty() {
            continue;
        }
        let terms = if binary.split("::").next() == Some(INTEGRATION) {
            &mut integration
        } else {
            &mut unit
        };
        if all == taken && !area.is_empty() {
            whole.push(area.to_owned());
        } else if all == taken {
            terms.push(Filter::Binary(binary.to_owned()).render());
        } else {
            terms.push(format!("(binary_id(={binary}) & test(/^({})$/))", names.join("|")));
        }
    }
    if !whole.is_empty() {
        integration.push(Filter::Areas(whole).render());
    }
    let join = |terms: Vec<String>| if terms.is_empty() { None } else { Some(terms.join(" | ")) };
    (join(unit), join(integration))
}
