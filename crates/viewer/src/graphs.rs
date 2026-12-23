//! "Summary by call graph": the overview's summary of a PR as the call
//! graphs it adds or changes, instead of the files it touches.
//!
//! A graph starts at a changed function that no other changed function
//! calls (its root) and holds the changed functions the root reaches. A
//! call through one unchanged item still counts (`on_change → save →
//! encode`), so that a small unchanged wrapper doesn't split a graph.
//! Graphs that share a changed function are merged, so that every
//! function is listed once. Types and constants don't merge graphs: they
//! are shared vocabulary, and one widely used type would otherwise glue
//! the whole PR together. A type that several graphs use is listed once,
//! on its own after the graphs, with the graphs that use it, rather than
//! under each of them. Tests, and the helpers in test code that they
//! call, are kept out of the graphs of the code they test: they are
//! listed under the graphs they reach. Only a changed test that reaches
//! none of those (an end-to-end test that runs a binary, say) starts a
//! graph of its own, with the changed helpers it calls (see
//! [`test_graphs`]). Everything in an integration test's target is test
//! code.
//!
//! Only resolved calls are followed, so a function called only through a
//! trait or from inside a macro starts a graph of its own. A trait impl's
//! method that nothing calls by a resolved call (`fmt` of a `Display`
//! impl, called by `format!`) is the exception: its graph joins the first
//! graph that uses its type, after that graph's own functions, so that it
//! is listed with the type rather than alone. That says only where the
//! type is used, not that the graph calls the method. The same goes for
//! an inherent method of a changed type that no function calls, such as
//! a constructor called only in a constant's value
//! (`const HOOK: Hook = Hook::new(…)`): it joins a graph that lists such
//! a constant, else the first graph that uses the type, and the overview
//! lists it right after the type. Likewise, an uncalled method of a
//! changed trait joins the first graph that uses the trait or calls
//! another of its methods, so that the overview can list it right after
//! the trait.
//!
//! A graph of more than [`MAX_ROWS`] functions is too large to review in
//! one go, so it is split at the functions through which alone its roots
//! reach a part of it (see [`split`]). The graphs split from one stay
//! together in the list, the root's first.

use crate::code::{esc, esc_name};
use crate::data::{Data, changed};
use model::{Item, Kind, Status};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use web_sys::Element;

/// Roots named in a graph's heading. The others are counted, "+2 more",
/// and named in that count's tooltip: the graph's call tree lists them
/// all right below. Three names made headings wrap over several lines.
const SHOWN_ROOTS: usize = 1;
/// Entry points named on a graph's "Reached from" line.
const SHOWN_ENTRIES: usize = 4;
/// Deeper calls are indented like this depth, so that a long chain
/// still fits on a phone.
const MAX_INDENT: usize = 5;
/// Functions a graph lists before it is split (see [`split`]).
const MAX_ROWS: usize = 40;
/// The fewest functions split off a graph as a part of their own.
const MIN_PART: usize = 5;
/// How far a test's calls are followed to find the graphs it tests.
const TEST_DEPTH: usize = 4;

/// One changed call graph.
#[derive(Debug, Default)]
pub struct Graph {
    /// Changed functions that no other changed function calls, in reading
    /// order.
    pub roots: Vec<String>,
    /// The changed functions in call order, roots first.
    pub rows: Vec<Row>,
    /// Changed types and constants that the functions use.
    pub types: Vec<String>,
    /// Of `types`, those that other graphs use too. The overview lists
    /// them once, apart from the graphs, rather than under each.
    pub shared: Vec<String>,
    /// Test functions that reach the graph.
    pub tests: Vec<String>,
    /// Changed test helpers that those tests call.
    pub helpers: Vec<String>,
    /// The graphs split from one graph (see [`split`]) share this number.
    pub family: usize,
}

/// A changed function of a graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    /// Calls from its root, 0 for a root.
    pub depth: usize,
    /// The unchanged item through which its caller in the graph calls it.
    pub via: Option<String>,
    /// The type of the trait impl whose method this row is (or the trait
    /// whose method it is), for a row that the graph lists because it
    /// uses that type or trait, not because one of its functions calls
    /// the method (see the module docs).
    pub impl_of: Option<String>,
}

/// The changed call graphs of the PR, and the changes they don't cover.
#[derive(Debug, Default)]
pub struct Graphs {
    /// Largest first.
    pub graphs: Vec<Graph>,
    /// Changed tests and test helpers not listed under a graph.
    pub tests: Vec<String>,
    /// Changed types and constants that several graphs use, in reading
    /// order.
    pub shared: Vec<String>,
    /// Changed types and constants no graph uses.
    pub other: Vec<String>,
    /// Removed items outside tests.
    pub removed: Vec<String>,
    /// Whether the graphs are grouped by crate (see [`by_crate`]).
    pub by_crate: bool,
}

impl Graph {
    /// The types and constants that only this graph uses.
    pub fn own_types(&self) -> impl Iterator<Item = &String> {
        self.types.iter().filter(|t| !self.shared.contains(t))
    }
}

impl Graphs {
    /// The crate that the `i`th graph is listed under, when the graphs
    /// are grouped by crate.
    pub fn home(&self, i: usize) -> Option<&str> {
        self.by_crate.then(|| home(&self.graphs[i]))
    }

    /// The indices of the graphs that use shared type `id`.
    pub fn users(&self, id: &str) -> Vec<usize> {
        (0..self.graphs.len())
            .filter(|&i| self.graphs[i].shared.iter().any(|t| t == id))
            .collect()
    }
}

/// Whether an item is test code: a test, code compiled only for tests,
/// or anything in an integration test's target, where the analysis marks
/// only the test functions.
pub fn is_test(it: &Item) -> bool {
    it.info.test || it.info.test_only || crate_of(&it.info.id).starts_with("test:")
}

/// A changed item the summary lists: no modules and impls (their members
/// are listed), no items of other crates, and none that moved unchanged with
/// their module or type, which have an entry of their own.
fn listed(d: &Data, it: &Item) -> bool {
    changed(it)
        && !d.moved_along(&it.info.id)
        && !matches!(it.info.kind, Kind::Mod | Kind::Impl)
        && d.external(&it.info.id).is_none()
}

/// A function that can be part of a graph.
fn node(d: &Data, it: &Item) -> bool {
    listed(d, it) && it.status != Status::Removed && it.info.kind.is_callable() && !is_test(it)
}

/// A changed type or constant that a graph can list: a graph of tests
/// (`of_tests`) those in test code, any other graph the others.
fn is_type(d: &Data, it: &Item, of_tests: bool) -> bool {
    listed(d, it)
        && !it.info.kind.is_callable()
        && is_test(it) == of_tests
        && it.status != Status::Removed
}

/// The items that call or use `id`, removed ones left out.
fn callers_of<'a>(d: &'a Data, id: &str) -> Vec<&'a str> {
    let callers = d.callers.get(id).into_iter().flatten();
    let users = d.used_by.get(id).into_iter().flatten().map(|(u, _)| u);
    let mut v: Vec<&str> = callers
        .chain(users)
        .map(String::as_str)
        .filter(|u| *u != id)
        .filter(|u| d.item(u).is_some_and(|it| it.status != Status::Removed))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// What an item calls, uses or names, in the order it does so in its
/// source; calls and uses it doesn't name there (e.g. from inside a macro)
/// come last.
fn callees_in_order(d: &Data, it: &Item) -> Vec<String> {
    let mut at: Vec<((u32, u32), &str)> = it
        .info
        .source_refs
        .iter()
        .filter_map(|(pos, r)| {
            let (l, c) = pos.split_once(':')?;
            Some(((l.parse().ok()?, c.parse().ok()?), r.id.as_deref()?))
        })
        .collect();
    at.sort();
    let named = at.into_iter().map(|(_, id)| id);
    let rest = it
        .info
        .calls
        .iter()
        .map(|c| c.to.as_str())
        .chain(it.info.uses.iter().map(|u| u.to.as_str()));
    let mut seen = HashSet::new();
    named
        .chain(rest)
        .filter(|id| *id != it.info.id && d.item(id).is_some() && seen.insert(*id))
        .map(str::to_string)
        .collect()
}

/// What item `it` names on its added lines, so that a graph lists what
/// the diff shows first. Nothing for a new item, all of whose lines are
/// added.
fn called_on_changed_lines(it: &Item) -> HashSet<&str> {
    if it.status != Status::Changed {
        return HashSet::new();
    }
    // An item's source has no hunk header: its first line is the item's
    // line in the new file.
    let mut line = it.info.line;
    let mut added = HashSet::new();
    for l in &it.source {
        match l.0 {
            '-' => {}
            '+' => {
                added.insert(line);
                line += 1;
            }
            _ => line += 1,
        }
    }
    it.info
        .source_refs
        .iter()
        .filter_map(|(pos, r)| {
            let line: usize = pos.split_once(':')?.0.parse().ok()?;
            added.contains(&line).then_some(r.id.as_deref()?)
        })
        .collect()
}

/// Groups `nodes`, changed functions, into call graphs, with the types
/// and constants they use. `of_tests`: they are test code. The graphs of
/// one call are numbered as families from 0.
fn group(d: &Data, nodes: &BTreeSet<&str>, of_tests: bool) -> Vec<Graph> {
    // The graph's edges, from caller to callee: direct, or through one
    // unchanged item.
    let mut kids: HashMap<&str, BTreeMap<&str, Option<&str>>> = HashMap::new();
    let mut parents: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for &c in nodes {
        for p in callers_of(d, c) {
            let mut add = |p: &'_ str, via: Option<&'_ str>| {
                // Through the item's own id, to tie the lifetimes to `d`.
                let (Some(pi), Some(ci)) = (d.item(p), d.item(c)) else {
                    return;
                };
                let (p, c) = (pi.info.id.as_str(), ci.info.id.as_str());
                let via = via.and_then(|v| d.item(v)).map(|v| v.info.id.as_str());
                let e = kids.entry(p).or_default().entry(c).or_insert(via);
                if via.is_none() {
                    *e = None;
                }
                parents.entry(c).or_default().insert(p);
            };
            if nodes.contains(p) {
                add(p, None);
            } else if d.item(p).is_some_and(|it| {
                (!changed(it) || d.moved_along(&it.info.id)) && (of_tests || !is_test(it))
            }) {
                for pp in callers_of(d, p) {
                    if nodes.contains(pp) && pp != c {
                        add(pp, Some(p));
                    }
                }
            }
        }
    }
    let reach = |r| {
        let mut seen: HashSet<&str> = HashSet::from([r]);
        let mut queue = VecDeque::from([r]);
        while let Some(x) = queue.pop_front() {
            for &k in kids.get(x).into_iter().flat_map(|m| m.keys()) {
                if seen.insert(k) {
                    queue.push_back(k);
                }
            }
        }
        seen
    };
    let reached: HashMap<&str, HashSet<&str>> = nodes.iter().map(|&n| (n, reach(n))).collect();
    // A root: every changed caller is one it reaches itself (a cycle).
    // Of a cycle, only the first in reading order.
    let mut sorted: Vec<&Item> = nodes.iter().filter_map(|n| d.item(n)).collect();
    sorted.sort_by(|a, b| d.reading_order(a, b));
    let mut roots: Vec<&str> = Vec::new();
    for it in &sorted {
        let n = it.info.id.as_str();
        let own = &reached[n];
        let top = parents
            .get(n)
            .is_none_or(|ps| ps.iter().all(|p| own.contains(p)));
        if top && !roots.iter().any(|r| reached[r].contains(n)) {
            roots.push(n);
        }
    }
    // Merge roots that reach a common function.
    let mut group_of: HashMap<&str, usize> = HashMap::new();
    let mut groups: Vec<Vec<&str>> = Vec::new();
    for &r in &roots {
        let mut hit: Vec<usize> = reached[r]
            .iter()
            .filter_map(|n| group_of.get(n).copied())
            .collect();
        hit.sort();
        hit.dedup();
        let g = match hit.first() {
            Some(&g) => {
                // Fold the other groups into the first.
                for &o in hit[1..].iter().rev() {
                    let moved = std::mem::take(&mut groups[o]);
                    groups[g].extend(moved);
                }
                g
            }
            None => {
                groups.push(Vec::new());
                groups.len() - 1
            }
        };
        groups[g].push(r);
        for &o in &groups[g] {
            for &n in &reached[o] {
                group_of.insert(n, g);
            }
        }
    }
    let order: HashMap<&str, usize> = roots.iter().enumerate().map(|(i, r)| (*r, i)).collect();
    let mut graphs: Vec<Graph> = groups
        .into_iter()
        .filter(|g| !g.is_empty())
        .enumerate()
        .flat_map(|(family, mut g)| {
            g.sort_by_key(|r| order[r]);
            let mut parts = split(d, &g, &kids);
            for p in &mut parts {
                p.family = family;
            }
            parts
        })
        .collect();
    // Largest first, but the parts of a graph that was split together,
    // in the order `split` gives them.
    let mut size: HashMap<usize, usize> = HashMap::new();
    for g in &graphs {
        *size.entry(g.family).or_default() += g.rows.len();
    }
    graphs.sort_by_key(|g| (std::cmp::Reverse(size[&g.family]), g.family));

    // Types and constants, of every graph that uses them.
    for g in &mut graphs {
        let rows: Vec<&Item> = g.rows.iter().filter_map(|r| d.item(&r.id)).collect();
        let mut types: Vec<&Item> = rows
            .iter()
            .flat_map(|it| callees_in_order(d, it))
            .filter_map(|id| d.item(&id))
            .filter(|t| is_type(d, t, of_tests))
            .collect();
        types.sort_by(|a, b| d.reading_order(a, b));
        types.dedup_by(|a, b| a.info.id == b.info.id);
        // Each followed by the changed types it uses in turn (an alias's
        // target, a field's type), so that `type Task = Shared<Inner>`
        // brings `Inner` along, right after it.
        fn add<'a>(
            d: &'a Data,
            t: &'a Item,
            of_tests: bool,
            seen: &mut HashSet<&'a str>,
            out: &mut Vec<String>,
        ) {
            if !seen.insert(t.info.id.as_str()) {
                return;
            }
            out.push(t.info.id.clone());
            for u in callees_in_order(d, t) {
                if let Some(u) = d.item(&u).filter(|u| is_type(d, u, of_tests)) {
                    add(d, u, of_tests, seen, out);
                }
            }
        }
        let mut seen = HashSet::new();
        g.types.clear();
        for t in types {
            add(d, t, of_tests, &mut seen, &mut g.types);
        }
    }
    join_trait_impls(d, &mut graphs);
    graphs
}

/// The changed tests of `rest` with the changed helpers they call, as
/// call graphs. `rest`: the changed functions in test code that aren't
/// listed under a graph of the code they test. A function that shares no
/// call with another one makes no graph, so that a PR that adds many
/// small tests doesn't get one for each: those are listed on their own.
fn test_graphs(d: &Data, rest: &BTreeSet<&str>) -> Vec<Graph> {
    let mut graphs = group(d, rest, true);
    graphs.retain(|g| g.rows.len() > 1);
    graphs
}

/// Lists each test under the graphs from the `from`th on that it reaches,
/// with the changed helpers it calls. Returns the tests and helpers that
/// it listed. A test or helper that is one of the graphs' own functions
/// isn't listed again under a graph of tests.
fn list_tests<'a>(d: &'a Data, graphs: &mut [Graph], from: usize) -> HashSet<&'a str> {
    // Tests, under every graph they reach.
    let mut tests: Vec<&Item> = d.items().filter(|it| it.info.test).collect();
    tests.sort_by(|a, b| d.reading_order(a, b));
    let mut shown_tests = HashSet::new();
    let graph_of: HashMap<String, usize> = graphs
        .iter()
        .enumerate()
        .skip(from)
        .flat_map(|(i, g)| g.rows.iter().map(move |r| (r.id.clone(), i)))
        .collect();
    for t in &tests {
        // The graphs the test reaches, each with how many calls away.
        let mut hit: BTreeMap<usize, usize> = BTreeMap::new();
        // Changed test helpers the test calls, in call order.
        let mut helpers: Vec<&str> = Vec::new();
        let mut seen = HashSet::from([t.info.id.as_str()]);
        let mut queue = VecDeque::from([(t.info.id.as_str(), 0)]);
        while let Some((x, depth)) = queue.pop_front() {
            if let Some(&g) = graph_of.get(x) {
                hit.entry(g).or_insert(depth);
            }
            let Some(it) = d.item(x) else { continue };
            if depth > 0
                && is_test(it)
                && !it.info.test
                && listed(d, it)
                && !graph_of.contains_key(x)
            {
                helpers.push(x);
            }
            if depth == TEST_DEPTH {
                continue;
            }
            for c in callees_in_order(d, it) {
                if let Some(ci) = d.item(&c)
                    && ci.info.kind.is_callable()
                    && seen.insert(ci.info.id.as_str())
                {
                    queue.push_back((ci.info.id.as_str(), depth + 1));
                }
            }
        }
        // Of the graphs split from one, only those it reaches first: a
        // test of `main` isn't listed under each part that `main` calls.
        let mut nearest: HashMap<usize, usize> = HashMap::new();
        for (&g, &depth) in &hit {
            let n = nearest.entry(graphs[g].family).or_insert(depth);
            *n = (*n).min(depth);
        }
        let hit = hit
            .into_iter()
            .filter(|&(g, _)| graph_of.get(&t.info.id) != Some(&g))
            .filter(|&(g, depth)| nearest[&graphs[g].family] == depth)
            .map(|(g, _)| g)
            .collect::<Vec<_>>();
        for g in hit {
            graphs[g].tests.push(t.info.id.clone());
            shown_tests.insert(t.info.id.as_str());
            for &h in &helpers {
                if !graphs[g].helpers.iter().any(|x| x == h) {
                    graphs[g].helpers.push(h.to_string());
                }
                shown_tests.insert(h);
            }
        }
    }
    shown_tests
}

/// Groups the PR's changed functions into call graphs.
pub fn graphs(d: &Data) -> Graphs {
    let nodes: BTreeSet<&str> = d
        .items()
        .filter(|it| node(d, it))
        .map(|it| it.info.id.as_str())
        .collect();
    let mut graphs = group(d, &nodes, false);
    let mut shown_tests = list_tests(d, &mut graphs, 0);
    // The tests that reach none of these graphs, and their helpers.
    let rest: BTreeSet<&str> = d
        .items()
        .filter(|it| is_test(it) && listed(d, it))
        .filter(|it| it.status != Status::Removed && it.info.kind.is_callable())
        .map(|it| it.info.id.as_str())
        .filter(|id| !shown_tests.contains(id))
        .collect();
    let first = graphs.len();
    let families = graphs.iter().map(|g| g.family + 1).max().unwrap_or(0);
    graphs.extend(test_graphs(d, &rest).into_iter().map(|mut g| {
        g.family += families;
        g
    }));
    shown_tests.extend(list_tests(d, &mut graphs, first));
    shown_tests.extend(
        graphs[first..]
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| &r.id).chain(&g.types))
            .filter_map(|id| d.item(id))
            .map(|it| it.info.id.as_str()),
    );
    let used: HashSet<String> = graphs.iter().flat_map(|g| g.types.clone()).collect();
    // The graphs of a package together, and within it those of each of
    // its targets, both in the order of their largest graph, so that the
    // graph numbers count up through the groups.
    let mut packages: HashMap<String, usize> = HashMap::new();
    let mut targets: HashMap<String, usize> = HashMap::new();
    for g in &graphs {
        let n = packages.len();
        packages.entry(package_of(d, home(g))).or_insert(n);
        let n = targets.len();
        targets.entry(home(g).to_string()).or_insert(n);
    }
    graphs.sort_by_key(|g| (packages[&package_of(d, home(g))], targets[home(g)]));
    // Of the graphs split from one, only the first that uses a type lists
    // it, so that the split doesn't make it shared.
    let mut first_user: HashSet<(usize, String)> = HashSet::new();
    for g in &mut graphs {
        let family = g.family;
        g.types.retain(|t| first_user.insert((family, t.clone())));
    }
    // A type that several graphs use is listed once, on its own, rather
    // than under each of them.
    let mut users: HashMap<String, usize> = HashMap::new();
    for t in graphs.iter().flat_map(|g| &g.types) {
        *users.entry(t.clone()).or_default() += 1;
    }
    for g in &mut graphs {
        g.shared = g.types.iter().filter(|t| users[*t] > 1).cloned().collect();
    }
    let mut shared: Vec<&Item> = users
        .iter()
        .filter(|(_, n)| **n > 1)
        .filter_map(|(t, _)| d.item(t))
        .collect();
    shared.sort_by(|a, b| d.reading_order(a, b));
    let shared: Vec<String> = shared.iter().map(|t| t.info.id.clone()).collect();

    let mut rest: Vec<&Item> = d
        .items()
        .filter(|it| listed(d, it))
        .filter(|it| !nodes.contains(it.info.id.as_str()))
        .collect();
    rest.sort_by(|a, b| d.reading_order(a, b));
    let by_crate = by_crate(d, &graphs);
    let mut out = Graphs {
        graphs,
        shared,
        by_crate,
        ..Default::default()
    };
    for it in rest {
        let id = it.info.id.clone();
        if is_test(it) {
            if !shown_tests.contains(id.as_str()) {
                out.tests.push(id);
            }
        } else if it.status == Status::Removed {
            out.removed.push(id);
        } else if !used.contains(&id) {
            out.other.push(id);
        }
    }
    // The tests of a module (or integration test) together, in the order
    // of their first test, as the lists group them.
    let mut first: HashMap<String, usize> = HashMap::new();
    for id in &out.tests {
        let n = first.len();
        first.entry(test_group(d, id)).or_insert(n);
    }
    out.tests.sort_by_key(|id| first[&test_group(d, id)]);
    out
}

/// The type that method `id` is listed for when no function calls it,
/// apart from tests unless it is test code itself (see the module docs):
/// `fmt` of `impl Display for Token` gives `Token`, and so does
/// `Token::new` of a changed `Token`. For such a method of a changed
/// trait: the trait.
fn uncalled_impl_of<'a>(d: &'a Data, id: &str) -> Option<&'a str> {
    let it = d.item(id)?;
    let of_tests = is_test(it);
    let ty = if it.info.kind == Kind::TraitMethod {
        d.item(it.info.parent.as_deref()?)
            .filter(|t| t.info.kind == Kind::Trait && changed(t))?
    } else if it.info.trait_ref.is_some() {
        d.item(it.info.self_ty.as_deref()?)?
    } else {
        // An inherent method, of a type that a graph can list.
        d.item(it.info.self_ty.as_deref()?)
            .filter(|t| is_type(d, t, of_tests))?
    };
    let called = callers_of(d, id).iter().any(|c| {
        d.item(c)
            .is_some_and(|c| c.info.kind.is_callable() && (of_tests || !is_test(c)))
    });
    (!called).then_some(ty.info.id.as_str())
}

/// The constants and statics, apart from tests, whose values call `id`.
/// Those in test code too when `id` is.
fn called_in<'a>(d: &'a Data, id: &str) -> Vec<&'a str> {
    let of_tests = d.item(id).is_some_and(is_test);
    callers_of(d, id)
        .into_iter()
        .filter(|c| {
            d.item(c)
                .is_some_and(|c| !c.info.kind.is_callable() && (of_tests || !is_test(c)))
        })
        .collect()
}

/// Moves each graph whose roots are all uncalled methods listed for a
/// type (see the module docs) into another graph that uses the type of
/// its first root: one that lists a constant whose value calls a root,
/// else the first. For uncalled methods of a changed trait, that is the
/// first graph that uses the trait or calls another of its methods.
fn join_trait_impls(d: &Data, graphs: &mut Vec<Graph>) {
    let impl_of: Vec<Option<String>> = graphs
        .iter()
        .map(|g| {
            let tys: Vec<&str> = g
                .roots
                .iter()
                .map_while(|r| uncalled_impl_of(d, r))
                .collect();
            (tys.len() == g.roots.len())
                .then(|| tys.first().map(|t| t.to_string()))
                .flatten()
        })
        .collect();
    let mut joined = vec![false; graphs.len()];
    for i in 0..graphs.len() {
        let Some(ty) = &impl_of[i] else { continue };
        // Into a graph of other functions, not into one that is moved
        // itself.
        let uses = |g: &Graph| {
            g.types.contains(ty)
                || g.rows.iter().any(|r| {
                    d.item(&r.id)
                        .is_some_and(|it| it.info.parent.as_ref() == Some(ty))
                })
        };
        let consts: Vec<&str> = graphs[i]
            .roots
            .iter()
            .flat_map(|r| called_in(d, r))
            .collect();
        let lists_const = |g: &Graph| g.types.iter().any(|t| consts.contains(&t.as_str()));
        // Not into a graph that would grow too large (see [`split`]).
        let rows = graphs[i].rows.len();
        let open = |j: &usize| impl_of[*j].is_none() && graphs[*j].rows.len() + rows <= MAX_ROWS;
        let Some(to) = (0..graphs.len())
            .filter(open)
            .find(|&j| uses(&graphs[j]) && lists_const(&graphs[j]))
            .or_else(|| (0..graphs.len()).filter(open).find(|&j| uses(&graphs[j])))
        else {
            continue;
        };
        let from = std::mem::take(&mut graphs[i]);
        joined[i] = true;
        let roots: HashSet<&String> = from.roots.iter().collect();
        let g = &mut graphs[to];
        for mut row in from.rows {
            if roots.contains(&row.id) {
                row.impl_of = uncalled_impl_of(d, &row.id).map(str::to_string);
            }
            g.rows.push(row);
        }
        for t in from.types {
            if !g.types.contains(&t) {
                g.types.push(t);
            }
        }
    }
    let mut i = 0;
    graphs.retain(|_| {
        i += 1;
        !joined[i - 1]
    });
}

/// Kids of each function: the functions it calls, directly or through
/// one unchanged item (`Some(item)`).
type Kids<'a> = HashMap<&'a str, BTreeMap<&'a str, Option<&'a str>>>;

/// The graph of `roots`, split into parts when it lists more than
/// [`MAX_ROWS`] functions.
///
/// A part is a function and the functions that only it reaches: those
/// that the graph's roots reach only through it (its dominator subtree).
/// In a graph too large, each part of [`MIN_PART`] or more functions is
/// split off, and split in turn when too large itself. The rest stay
/// with the roots, one graph for each set of them that call each other
/// there, split the same way when still too large: without the calls
/// from the parts split off, more of them have a single function that
/// reaches them. The graphs come in this order: the parts of the roots,
/// the rest that holds roots, the other parts, and last the functions
/// that several parts reach (a helper of two parts, say).
///
/// A graph whose every part is smaller than [`MIN_PART`], such as one
/// root calling 50 functions that call nothing else, stays whole.
fn split<'a>(d: &Data, roots: &[&'a str], kids: &Kids<'a>) -> Vec<Graph> {
    split_within(d, roots, kids, None)
}

/// [`split`], of only the functions `within`, when given.
fn split_within<'a>(
    d: &Data,
    roots: &[&'a str],
    kids: &Kids<'a>,
    within: Option<&HashSet<&'a str>>,
) -> Vec<Graph> {
    let next = |n: &'a str| {
        kids.get(n)
            .into_iter()
            .flat_map(|m| m.keys().copied())
            .filter(move |k| within.is_none_or(|w| w.contains(k)))
    };
    let mut all: Vec<&'a str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&'a str> = roots.to_vec();
    while let Some(n) = stack.pop() {
        if seen.insert(n) {
            all.push(n);
            stack.extend(next(n));
        }
    }
    if all.len() <= MAX_ROWS {
        return vec![build(d, roots, kids, within)];
    }
    let idom = dominators(roots, &next);
    // The dominator tree, children in reading order.
    sort_reading(d, &mut all);
    let mut children: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
    for &n in &all {
        children.entry(idom[n]).or_default().push(n);
    }
    let mut sizes: HashMap<Option<&str>, usize> = HashMap::new();
    fn size<'a>(
        children: &HashMap<Option<&'a str>, Vec<&'a str>>,
        n: Option<&'a str>,
        out: &mut HashMap<Option<&'a str>, usize>,
    ) -> usize {
        let kids = children.get(&n).into_iter().flatten();
        let s = 1 + kids.map(|c| size(children, Some(c), out)).sum::<usize>();
        out.insert(n, s);
        s
    }
    size(&children, None, &mut sizes);
    let subtree = |n: &'a str| {
        let mut out = HashSet::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            out.insert(x);
            stack.extend(children.get(&Some(x)).into_iter().flatten().copied());
        }
        out
    };
    // The parts split off, and the rest. A single root's parts are those
    // below it; it stays with the rest.
    let (top, mut rest) = match roots {
        [r] => (Some(*r), HashSet::from([*r])),
        _ => (None, HashSet::new()),
    };
    // Split off: the parts of the graph's roots, and the others.
    let (mut of_roots, mut parts) = (Vec::new(), Vec::new());
    for &c in children.get(&top).into_iter().flatten() {
        if sizes[&Some(c)] >= MIN_PART {
            let to = if roots.contains(&c) {
                &mut of_roots
            } else {
                &mut parts
            };
            to.push(c);
        } else {
            rest.extend(subtree(c));
        }
    }
    // Each set of the rest that call each other, from its functions that
    // no other function of the set calls (and the graph's roots), in
    // reading order.
    let mut sets: Vec<(Vec<&str>, HashSet<&str>)> = connected(&rest, kids)
        .into_iter()
        .map(|set| {
            let called: HashSet<&str> = set.iter().flat_map(|&p| next(p)).collect();
            let mut rs: Vec<&str> = set
                .iter()
                .copied()
                .filter(|n| roots.contains(n) || !called.contains(n))
                .collect();
            sort_reading(d, &mut rs);
            (rs, set)
        })
        .collect();
    sets.sort_by(|(a, _), (b, _)| match (a.first(), b.first()) {
        (Some(a), Some(b)) => cmp_reading(d, a, b),
        (a, b) => b.cmp(&a),
    });
    // The graph's roots first, in their order, then the other parts, then
    // the functions that several parts reach.
    of_roots.sort_by_key(|c| roots.iter().position(|r| r == c));
    let part_graphs = |cs: Vec<&'a str>| {
        cs.into_iter()
            .flat_map(|c| split_within(d, &[c], kids, Some(&subtree(c))))
            .collect::<Vec<_>>()
    };
    let (first, last): (Vec<_>, Vec<_>) = sets
        .into_iter()
        .partition(|(rs, _)| rs.iter().any(|r| roots.contains(r)));
    let rest_graphs = |sets: Vec<(Vec<&'a str>, HashSet<&'a str>)>| {
        let mut out = Vec::new();
        for (rs, set) in sets {
            // Split again only when that can make progress.
            if set.len() < all.len() && !rs.is_empty() {
                out.extend(split_within(d, &rs, kids, Some(&set)));
            } else {
                out.push(build(d, &rs, kids, Some(&set)));
            }
        }
        out
    };
    let mut out = part_graphs(of_roots);
    out.extend(rest_graphs(first));
    out.extend(part_graphs(parts));
    out.extend(rest_graphs(last));
    out
}

/// Compares ids in reading order (see [`Data::reading_order`]).
fn cmp_reading(d: &Data, a: &str, b: &str) -> std::cmp::Ordering {
    match (d.item(a), d.item(b)) {
        (Some(x), Some(y)) => d.reading_order(x, y),
        _ => a.cmp(b),
    }
}

/// Sorts ids in reading order.
fn sort_reading(d: &Data, ids: &mut [&str]) {
    ids.sort_by(|a, b| cmp_reading(d, a, b));
}

/// The sets of `nodes` that call each other, directly or not.
fn connected<'a>(nodes: &HashSet<&'a str>, kids: &Kids<'a>) -> Vec<HashSet<&'a str>> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for &n in nodes {
        for &k in kids.get(n).into_iter().flat_map(|m| m.keys()) {
            if nodes.contains(k) {
                adj.entry(n).or_default().push(k);
                adj.entry(k).or_default().push(n);
            }
        }
    }
    let mut sorted: Vec<&str> = nodes.iter().copied().collect();
    sorted.sort();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for n in sorted {
        if seen.contains(n) {
            continue;
        }
        let mut set = HashSet::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if seen.insert(x) {
                set.insert(x);
                stack.extend(adj.get(x).into_iter().flatten().copied());
            }
        }
        out.push(set);
    }
    out
}

/// Each function's immediate dominator, as reached from `roots`: `None`
/// for those that no single function dominates. (Cooper, Harvey and
/// Kennedy's iterative algorithm, over a virtual root above the roots.)
fn dominators<'a, I: Iterator<Item = &'a str>>(
    roots: &[&'a str],
    next: &impl Fn(&'a str) -> I,
) -> HashMap<&'a str, Option<&'a str>> {
    // Reverse postorder; the virtual root is 0.
    fn dfs<'a, I: Iterator<Item = &'a str>>(
        n: &'a str,
        next: &impl Fn(&'a str) -> I,
        seen: &mut HashSet<&'a str>,
        post: &mut Vec<&'a str>,
    ) {
        if !seen.insert(n) {
            return;
        }
        for k in next(n) {
            dfs(k, next, seen, post);
        }
        post.push(n);
    }
    let mut order: Vec<&str> = Vec::new();
    let mut seen = HashSet::new();
    for r in roots.iter().rev() {
        dfs(r, next, &mut seen, &mut order);
    }
    order.reverse();
    let index: HashMap<&str, usize> = order.iter().enumerate().map(|(i, n)| (*n, i + 1)).collect();
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); order.len() + 1];
    for r in roots {
        preds[index[r]].push(0);
    }
    for &n in &order {
        for k in next(n) {
            preds[index[k]].push(index[n]);
        }
    }
    let mut idom: Vec<Option<usize>> = vec![None; order.len() + 1];
    idom[0] = Some(0);
    let intersect = |idom: &[Option<usize>], mut a: usize, mut b: usize| {
        while a != b {
            while a > b {
                a = idom[a].unwrap_or(0);
            }
            while b > a {
                b = idom[b].unwrap_or(0);
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for i in 1..=order.len() {
            let new = preds[i]
                .iter()
                .filter(|&&p| idom[p].is_some())
                .fold(None, |acc, &p| {
                    Some(acc.map_or(p, |a| intersect(&idom, p, a)))
                });
            if new.is_some() && idom[i] != new {
                idom[i] = new;
                changed = true;
            }
        }
    }
    order
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, idom[i + 1].filter(|&j| j != 0).map(|j| order[j - 1])))
        .collect()
}

/// A graph's rows: depth first from each root, in call order, each
/// function once. With `within`, only those functions; any of them that
/// the roots don't reach within them become roots too.
fn build(d: &Data, roots: &[&str], kids: &Kids, within: Option<&HashSet<&str>>) -> Graph {
    #[allow(clippy::too_many_arguments)]
    fn visit(
        d: &Data,
        kids: &Kids,
        within: Option<&HashSet<&str>>,
        id: &str,
        depth: usize,
        via: Option<&str>,
        seen: &mut HashSet<String>,
        rows: &mut Vec<Row>,
    ) {
        if within.is_some_and(|w| !w.contains(id)) || !seen.insert(id.to_string()) {
            return;
        }
        rows.push(Row {
            id: id.to_string(),
            depth,
            via: via.map(str::to_string),
            impl_of: None,
        });
        let Some(next) = kids.get(id) else { return };
        let Some(it) = d.item(id) else { return };
        // Those it calls on its changed lines first, as its diff shows
        // them, then the rest; each in the order the function calls them
        // (or the item in between).
        let order: HashMap<String, usize> = callees_in_order(d, it)
            .into_iter()
            .enumerate()
            .map(|(i, c)| (c, i))
            .collect();
        let new = called_on_changed_lines(it);
        let mut next: Vec<(&str, Option<&str>)> = next.iter().map(|(k, v)| (*k, *v)).collect();
        next.sort_by_key(|(k, via)| {
            let c = via.unwrap_or(k);
            (
                !new.contains(c),
                order.get(c).copied().unwrap_or(usize::MAX),
            )
        });
        for (k, v) in next {
            visit(d, kids, within, k, depth + 1, v, seen, rows);
        }
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut roots: Vec<&str> = roots.to_vec();
    for r in &roots {
        visit(d, kids, within, r, 0, None, &mut seen, &mut rows);
    }
    if let Some(w) = within {
        let mut rest: Vec<&str> = w.iter().copied().filter(|n| !seen.contains(*n)).collect();
        sort_reading(d, &mut rest);
        for n in rest {
            if !seen.contains(n) {
                roots.push(n);
                visit(d, kids, within, n, 0, None, &mut seen, &mut rows);
            }
        }
    }
    Graph {
        roots: roots.iter().map(|r| r.to_string()).collect(),
        rows,
        ..Default::default()
    }
}

/// The entry points that reach a graph's roots, each with the shortest
/// chain from it: a public item, or an item nothing calls (`main`, a
/// callback). Tests are left out; they're listed apart.
pub fn entries(d: &Data, g: &Graph) -> Vec<Vec<String>> {
    let roots: HashSet<&str> = g.roots.iter().map(String::as_str).collect();
    let mut prev: HashMap<&str, &str> = HashMap::new();
    let mut queue: VecDeque<&str> = VecDeque::new();
    for r in &g.roots {
        // A public root is an entry point itself.
        if d.item(r).is_some_and(|it| !d.in_public_api(it)) {
            prev.insert(r, r);
            queue.push_back(r);
        }
    }
    let mut found: Vec<&str> = Vec::new();
    while let Some(cur) = queue.pop_front() {
        let up: Vec<&str> = callers_of(d, cur)
            .into_iter()
            .filter(|c| {
                d.item(c).is_some_and(|it| {
                    !is_test(it) && !matches!(it.info.kind, Kind::Mod | Kind::Impl)
                })
            })
            .collect();
        if up.is_empty() && !roots.contains(cur) {
            found.push(cur);
        }
        for n in up {
            if prev.contains_key(n) {
                continue;
            }
            prev.insert(n, cur);
            if d.item(n).is_some_and(|it| d.in_public_api(it)) {
                found.push(n);
            } else {
                queue.push_back(n);
            }
        }
    }
    found
        .into_iter()
        .map(|e| {
            let mut path = vec![e.to_string()];
            let mut cur = e;
            while prev[cur] != cur {
                cur = prev[cur];
                path.push(cur.to_string());
            }
            path
        })
        .collect()
}

/// A link to an item, with a ✓ in review mode once it is reviewed.
fn item_link(d: &Data, id: &str) -> String {
    let kind = d.item(id).map_or("fn", |it| it.info.kind.css());
    // Public functions in a bolder weight, so that they are easy to spot.
    let public = d
        .item(id)
        .filter(|it| it.info.kind.is_callable() && d.in_public_api(it))
        .map_or("", |_| " pub");
    format!(
        r#"<a class="ref{public}" data-id="{}" data-kind="{kind}"{}><code>{}</code></a>"#,
        esc(id),
        crate::nav::item_href(id),
        crate::review::item_tag_html(id, &crate::canvas::name_parts_html(&d.display_name_of(id))),
    )
}

/// The crate that item or module `id` is in: its id up to the first
/// `::`, e.g. `bin:tool` for `bin:tool::main`.
pub fn crate_of(id: &str) -> &str {
    id.split_once("::").map_or(id, |(c, _)| c)
}

/// The crate that graph `g` is listed under: that of its first root.
pub fn home(g: &Graph) -> &str {
    g.roots.first().map_or("", |r| crate_of(r))
}

/// Whether the overview groups the graphs by crate: when they start in
/// several crates (a library and its binary, examples, tests), or when
/// the workspace has several libraries, so that a graph's name alone
/// doesn't say which crate it is in. A PR that changes only one crate of
/// a package keeps a flat list.
fn by_crate(d: &Data, graphs: &[Graph]) -> bool {
    let homes: HashSet<&str> = graphs.iter().map(home).collect();
    let libraries = d.roots().iter().filter(|c| !c.contains(':')).count();
    homes.len() > 1 || (libraries > 1 && !homes.is_empty())
}

/// A crate's Cargo target: "crate `core`" for a library, "binary
/// `tool`", "example `demo`", "test `e2e`".
pub fn crate_html(d: &Data, k: &str) -> String {
    let (kind, name) = d.target_kind_and_name(k);
    format!(
        r#"<span class="dim">{}</span> <code>{}</code>"#,
        esc(kind),
        esc_name(&name)
    )
}

/// The package that crate `k` is built from, by its manifest: the key
/// that the graphs are grouped by.
pub fn package_of(d: &Data, k: &str) -> String {
    let t = d.target(k);
    if t.manifest.is_empty() {
        t.package
    } else {
        t.manifest
    }
}

/// The directory of a package's manifest, `""` at the top.
fn package_dir(t: &model::CrateTarget) -> &str {
    t.manifest
        .strip_suffix("Cargo.toml")
        .unwrap_or("")
        .trim_end_matches('/')
}

/// A package that is a workspace member under an `examples/` directory,
/// like dora's example nodes. Cargo builds them as ordinary packages
/// (their `main` is a binary), but by the same convention by which it
/// finds a package's own examples in `examples/`, they are example code.
fn example_package(t: &model::CrateTarget) -> bool {
    package_dir(t).split('/').any(|c| c == "examples")
}

/// Whether crate `k` is what its package is named for: its library, or
/// the binary of a package without one (`src/main.rs`), so that the
/// package's heading says it already.
fn main_target(d: &Data, k: &str) -> bool {
    let t = d.target(k);
    t.kind == "lib"
        || (t.kind == "bin"
            && t.name == t.package
            && !d.roots().iter().any(|r| {
                r != k && d.target(r).kind == "lib" && package_of(d, r) == package_of(d, k)
            }))
}

/// Whether the graphs of crate `k` get a heading of their own under
/// their box's: when its package has graphs in other targets too, so
/// that the box is the package's.
pub fn names_target(d: &Data, gs: &Graphs, k: &str) -> bool {
    let package = package_of(d, k);
    gs.graphs
        .iter()
        .any(|g| home(g) != k && package_of(d, home(g)) == package)
}

/// The title of the box of crate `k`'s package, by what it holds. A
/// package is a "crate" as in common usage and on crates.io, by its
/// package name: "crate `dora-cli`" for a library, or for a package with
/// graphs in several targets, which then get a heading each inside. A
/// package under `examples/` is "example `filter`"; a binary-only
/// package "binary `tool`"; a lone integration test, example or bench
/// of a package is titled by that target, "test `e2e`".
pub fn box_title_html(d: &Data, gs: &Graphs, k: &str) -> String {
    let t = d.target(k);
    let at = match package_dir(&t) {
        "" if t.manifest.is_empty() => String::new(),
        "" => r#" <span class="cg-at">Cargo.toml</span>"#.to_string(),
        // A directory named like the package would only repeat its name.
        dir if dir == t.package => String::new(),
        dir => format!(r#" <span class="cg-at">{}</span>"#, esc(dir)),
    };
    let example = example_package(&t);
    if names_target(d, gs, k) {
        let tag = if example {
            r#" <span class="cg-tag" title="A workspace member under examples/: example code, though Cargo builds it as an ordinary package">example</span>"#
        } else {
            ""
        };
        format!(
            r#"<span class="dim">crate</span> <code>{}</code>{tag}{at}"#,
            esc_name(&t.package)
        )
    } else if example && main_target(d, k) {
        format!(
            r#"<span class="dim" title="A workspace member under examples/: example code, though Cargo builds it as an ordinary package">example</span> <code>{}</code>{at}"#,
            esc_name(&t.package)
        )
    } else if main_target(d, k) && t.kind == "lib" {
        format!(
            r#"<span class="dim">crate</span> <code>{}</code>{at}"#,
            esc_name(&t.package)
        )
    } else if main_target(d, k) {
        format!("{}{at}", crate_html(d, k))
    } else {
        // An integration test, an example of a package, …: by its own
        // root file, since the package's directory doesn't locate it.
        target_html(d, k)
    }
}

/// A target's heading under its package's: its kind and name, and its
/// root file.
pub fn target_html(d: &Data, k: &str) -> String {
    let file = d.item(k).map_or(String::new(), |it| {
        format!(r#" <span class="cg-at">{}</span>"#, esc(&it.info.file))
    });
    format!("{}{file}", crate_html(d, k))
}

/// Which headings start before the `i`th graph, when the graphs are
/// grouped (`prev`: the graph listed before it): its package's, and its
/// target's if [`names_target`].
pub fn heads(d: &Data, gs: &Graphs, i: usize, prev: Option<usize>) -> (bool, bool) {
    let Some(h) = gs.home(i) else {
        return (false, false);
    };
    let prev = prev.and_then(|p| gs.home(p));
    let package = prev.is_none_or(|p| package_of(d, p) != package_of(d, h));
    let target = prev != Some(h) && names_target(d, gs, h);
    (package, target)
}

/// The heading of the changed tests of module `m`, which the lists of
/// tests group them by: an integration test (or other crate root) by its
/// target, "test `e2e`"; a module by its path, "`parser::tests`". A
/// module of a binary, example, … is followed by its target ("`cli::tests`
/// in binary `tool`"), and one of a library has its crate when the graphs
/// are `grouped`, as a library's path names it.
pub fn module_heading_html(d: &Data, m: &str, grouped: bool) -> String {
    if d.item(m).is_some_and(|it| d.is_root(it)) {
        return crate_html(d, m);
    }
    let k = crate_of(m);
    match m.strip_prefix(k).and_then(|r| r.strip_prefix("::")) {
        // A binary's, test's, … path starts with an id like `bin:tool`,
        // which no code can name, so its target is named apart.
        Some(rest) if k.contains(':') => format!(
            r#"<code>{}</code> <span class="dim">in</span> {}"#,
            esc_name(rest),
            crate_html(d, k)
        ),
        _ if grouped => crate_path_html(d, m),
        _ => format!("<code>{}</code>", esc_name(d.short_path(m))),
    }
}

/// The module that the lists of tests group item `id` under: its own.
pub fn test_group(d: &Data, id: &str) -> String {
    d.item(id)
        .map_or_else(|| crate_of(id).to_string(), |it| it.info.module.clone())
}

/// Changed tests, by their module or integration test, each module's
/// tests under its heading (see [`module_heading_html`]).
fn tests_by_module_html(d: &Data, ids: &[String], grouped: bool) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut by: HashMap<String, Vec<String>> = HashMap::new();
    for id in ids {
        let m = test_group(d, id);
        if !by.contains_key(&m) {
            order.push(m.clone());
        }
        by.entry(m).or_default().push(id.clone());
    }
    order
        .iter()
        .map(|m| {
            format!(
                r#"<div class="cg-mod-h">{}</div>{}"#,
                module_heading_html(d, m, grouped),
                bullets(changed_links(d, &by[m], None, None), usize::MAX, "")
            )
        })
        .collect()
}

/// Module `m`'s path with its crate, as code names it: "`core::parser`".
/// A tag follows for a target that isn't a library, with its kind, and
/// for a crate whose name says something else than its package (beyond
/// `-` for `_`), with the package, as the overview's boxes name it:
/// "`tool::cli` bin", "`dora` dora-node-api-python" (dora's Python node
/// API), "`render` bin · shapes-core", "`e2e::helpers` test · core".
fn crate_path_html(d: &Data, m: &str) -> String {
    let k = crate_of(m);
    let t = d.target(k);
    let name = if t.kind == "lib" {
        k.to_string()
    } else {
        t.name.replace('-', "_")
    };
    let kind = match t.kind.as_str() {
        "lib" => None,
        "build" => Some("build script"),
        kind => Some(kind),
    };
    let package =
        (t.name.replace('-', "_") != t.package.replace('-', "_")).then(|| esc_name(&t.package));
    let tag = match (kind, package) {
        (None, None) => String::new(),
        (Some(kind), None) => format!(r#" <span class="cg-tag">{}</span>"#, esc(kind)),
        (None, Some(p)) => format!(r#" <span class="cg-tag" title="Its package">{p}</span>"#),
        (Some(kind), Some(p)) => format!(
            r#" <span class="cg-tag" title="Its kind of target and its package">{} · {p}</span>"#,
            esc(kind)
        ),
    };
    format!(
        "<code>{}{}</code>{tag}",
        esc_name(&name),
        esc_name(&m[k.len()..])
    )
}

/// " in `m`", to follow the name of an item of module `m`. Nothing for
/// the crate root, which every path starts from. With `home`, the crate
/// that the graph is listed under, the path leaves out that crate, and
/// a module of another crate is named with its crate; an empty `home`
/// names every module's crate.
pub fn in_module(d: &Data, m: &str, home: Option<&str>) -> String {
    if m.is_empty() {
        return String::new();
    }
    let path = match home {
        Some(h) if crate_of(m) != h => crate_path_html(d, m),
        Some(h) => match m.strip_prefix(h).and_then(|r| r.strip_prefix("::")) {
            Some(rest) => format!("<code>{}</code>", esc_name(rest)),
            None => return String::new(),
        },
        None if d.item(m).is_some_and(|it| d.is_root(it)) => return String::new(),
        None => format!("<code>{}</code>", esc_name(d.short_path(m))),
    };
    format!(r#" <span class="cgi-mod"><span class="dim">in</span> {path}</span>"#)
}

/// " in `m`" after an item of a list, naming its module `m` where the
/// list doesn't already. `near` is the module that the reader has in
/// mind there: the one the graph's heading names, or a call tree row's
/// caller's. An item of `near` gets nothing. Otherwise an item of
/// another crate than `home`, the crate that the graphs are grouped
/// under, is named with its crate (see [`in_module`]), and one of
/// another module of `near`'s crate by its path within the crate or, where
/// that has fewer segments, relative to `near` (see [`relative_path`]), or
/// by the crate for the crate root. Without `near` (the lists that aren't of
/// one graph), only an item of another crate than `home` is named.
fn elsewhere(d: &Data, id: &str, home: Option<&str>, near: Option<&str>) -> String {
    let Some(it) = d.item(id) else {
        return String::new();
    };
    let m = it.info.module.as_str();
    match (home, near) {
        (_, Some(n)) if m == n => String::new(),
        (Some(h), _) if crate_of(id) != h => in_module(d, m, home),
        (_, Some(n)) if !m.is_empty() => {
            let k = crate_of(m);
            let path = match m.strip_prefix(k).and_then(|r| r.strip_prefix("::")) {
                Some(rest) if k == crate_of(n) => {
                    let rel = relative_path(m, n);
                    let segments = |p: &str| p.matches("::").count();
                    let path = rel
                        .as_deref()
                        .filter(|r| segments(r) < segments(rest))
                        .unwrap_or(rest);
                    format!("<code>{}</code>", esc_name(path))
                }
                _ => crate_path_html(d, m),
            };
            format!(r#" <span class="cgi-mod"><span class="dim">in</span> {path}</span>"#)
        }
        _ => String::new(),
    }
}

/// Module `m`'s path relative to module `near` of the same crate, as a
/// `use` in `near` could write it: "`self::lexer`" for a module inside
/// it, "`super::env`" for a sibling's. `None` for one more than two
/// levels up, where the `super`s would be harder to follow than the path.
pub fn relative_path(m: &str, near: &str) -> Option<String> {
    let (m, near): (Vec<&str>, Vec<&str>) = (m.split("::").collect(), near.split("::").collect());
    let common = m.iter().zip(&near).take_while(|(a, b)| a == b).count();
    let up = near.len() - common;
    if common == 0 || up > 2 {
        return None;
    }
    let start = if up == 0 {
        vec!["self"]
    } else {
        vec!["super"; up]
    };
    Some(
        start
            .into_iter()
            .chain(m[common..].iter().copied())
            .collect::<Vec<_>>()
            .join("::"),
    )
}

/// The module of graph `g`'s first root.
fn root_module<'a>(d: &'a Data, g: &Graph) -> Option<&'a str> {
    g.roots
        .first()
        .and_then(|r| d.item(r))
        .map(|it| it.info.module.as_str())
}

/// The first roots of graph `g` (see [`SHOWN_ROOTS`]), each written by
/// `name` and followed by its `tags`: "`a` · `b`". Their modules are left to the graph's
/// call tree, which names each root's (see [`graph_html`]): written out
/// here, a path for each root made the heading wrap over several lines.
/// The module is in each name's tooltip. Each name keeps its separator,
/// so that a line doesn't start with one.
pub fn roots_html(
    d: &Data,
    g: &Graph,
    name: impl Fn(&str) -> String,
    tags: impl Fn(&str) -> String,
) -> String {
    let shown = &g.roots[..g.roots.len().min(SHOWN_ROOTS)];
    shown
        .iter()
        .enumerate()
        .map(|(k, r)| {
            let module = d
                .item(r)
                .map_or(String::new(), |it| d.mod_label(&it.info.module));
            let sep = if k + 1 < shown.len() {
                r#"<span class="dim"> ·</span>"#
            } else {
                ""
            };
            format!(
                r#"<span class="cg-root" title="{}">{}{}{sep}</span>"#,
                esc(&module),
                name(r),
                tags(r)
            )
        })
        .collect()
}

/// "+2 more" after the roots of graph `g` that [`roots_html`] names,
/// with the others' names in its tooltip. Empty if it names them all.
pub fn more_roots_html(d: &Data, g: &Graph) -> String {
    let rest = g.roots.get(SHOWN_ROOTS..).unwrap_or_default();
    if rest.is_empty() {
        return String::new();
    }
    let names: Vec<String> = rest.iter().map(|r| d.display_name_of(r)).collect();
    format!(
        r#" <span class="dim more-roots" title="Also its roots: {}">+{} more</span>"#,
        esc(&names.join(", ")),
        rest.len()
    )
}

/// A link to an item that is context, not a change.
fn plain_link(d: &Data, id: &str, title: &str) -> String {
    let kind = d.item(id).map_or("fn", |it| it.info.kind.css());
    format!(
        r#"<a class="ref" data-id="{}" data-kind="{kind}" title="{}"{}><code>{}</code></a>"#,
        esc(id),
        esc(title),
        crate::nav::item_href(id),
        esc_name(&d.display_name_of(id))
    )
}

/// The SemVer label of a public item that needs attention: "⚠ breaking"
/// or "? check by hand". Non-breaking changes, the usual case, and
/// allowed breaking ones get none, so that these stand out.
fn api_tag(d: &Data, it: &Item) -> String {
    let attention = it
        .api
        .as_ref()
        .is_some_and(|a| a.level != model::ApiLevel::Compatible)
        && !d.breaking_allowed(it);
    if attention && d.in_public_api(it) {
        d.api_badge(it)
    } else {
        String::new()
    }
}

/// A badge for a new or removed item. Changed items, the usual case,
/// have none, so that the new ones stand out.
fn badge(it: &Item) -> &'static str {
    match it.status {
        Status::Added => r#"<span class="st st-added badge">new</span>"#,
        Status::Removed => r#"<span class="st st-removed badge">removed</span>"#,
        _ => "",
    }
}

/// A bulleted list, folded after `shown` entries.
fn bullets(entries: Vec<String>, shown: usize, more: &str) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let li = |e: &String| format!("<li>{e}</li>");
    let head: String = entries.iter().take(shown).map(li).collect();
    let rest = if entries.len() > shown {
        format!(
            r#"<details class="cg-fold"><summary>{} {more}</summary><ul class="cg-bul">{}</ul></details>"#,
            entries.len() - shown,
            entries.iter().skip(shown).map(li).collect::<String>()
        )
    } else {
        String::new()
    };
    let list = if head.is_empty() {
        String::new()
    } else {
        format!(r#"<ul class="cg-bul">{head}</ul>"#)
    };
    list + &rest
}

/// One labeled part of a graph.
fn fact(label: &str, body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    format!(r#"<div class="cg-label">{label}</div><div class="cg-val">{body}</div>"#)
}

/// Links to changed items, with their new or removed badge, and their
/// module where the heading doesn't name it (see [`elsewhere`]).
fn changed_links(d: &Data, ids: &[String], home: Option<&str>, near: Option<&str>) -> Vec<String> {
    changed_links_tagged(d, ids, home, near, true)
}

/// The change mark that a graph's lists put before an item's name, in
/// place of a `new` tag: `+` for a new item, `−` for a removed one, and
/// an empty slot of the same width for a changed one, so that every line
/// says which it is without a tag repeating down the list (as a PR that
/// adds a crate would have), and the names still line up.
fn change_mark(it: Option<&Item>) -> String {
    let (class, mark, title) = match it.map(|it| it.status) {
        Some(Status::Added) => ("cm-added", "+", "New"),
        Some(Status::Removed) => ("cm-removed", "−", "Removed"),
        _ => ("", "", ""),
    };
    if mark.is_empty() {
        return r#"<span class="cmark"></span>"#.to_string();
    }
    format!(r#"<span class="cmark {class}" title="{title}">{mark}</span>"#)
}

/// [`changed_links`], with a [`change_mark`] before each name instead of
/// `new` and `removed` tags when `marks`.
fn changed_links_tagged(
    d: &Data,
    ids: &[String],
    home: Option<&str>,
    near: Option<&str>,
    marks: bool,
) -> Vec<String> {
    ids.iter()
        .map(|id| {
            let (b, api) = d
                .item(id)
                .filter(|it| changed(it))
                .map_or(("", String::new()), |it| {
                    (if marks { "" } else { badge(it) }, api_tag(d, it))
                });
            let mark = if marks {
                change_mark(d.item(id))
            } else {
                String::new()
            };
            format!(
                "{mark}{}{} {b} {api}",
                item_link(d, id),
                elsewhere(d, id, home, near)
            )
            .trim_end()
            .to_string()
        })
        .collect()
}

/// The label in front of a graph's heading if its roots are all test code
/// (see [`crate::data::test_label`]).
pub fn test_label(d: &Data, g: &Graph) -> &'static str {
    let mut roots = g.roots.iter().filter_map(|r| d.item(r));
    match roots.next() {
        Some(first) if roots.all(is_test) => crate::data::test_label(first),
        _ => "",
    }
}

/// The graph's public roots beyond those in the heading, and where its
/// other roots are reached from: "`start` via `load`". The second comes
/// last on the card, after the calls, which are what it is about.
fn entries_html(d: &Data, g: &Graph, home: Option<&str>) -> String {
    // Tests aren't called: `cargo test` runs them. Helpers without a
    // changed caller are called by the unchanged tests listed above.
    if g.roots.iter().all(|r| d.item(r).is_some_and(is_test)) {
        return String::new();
    }
    let near = root_module(d, g);
    let mut paths = entries(d, g);
    paths.sort_by_key(Vec::len);
    let reached: Vec<String> = paths
        .iter()
        .map(|path| {
            let title = path
                .iter()
                .map(|id| d.display_name_of(id))
                .collect::<Vec<_>>()
                .join(" → ");
            let mut s = plain_link(d, &path[0], &title) + &elsewhere(d, &path[0], home, near);
            // The items in between, without the root itself.
            if let Some(first) = path[1..path.len() - 1].first() {
                s.push_str(&format!(
                    r#" <span class="dim">via</span> {}"#,
                    plain_link(d, first, &title)
                ));
            }
            s
        })
        .collect();
    let any_public = g
        .roots
        .iter()
        .any(|r| d.item(r).is_some_and(|it| d.in_public_api(it)));
    let reached = if reached.is_empty() && !any_public {
        r#"<span class="dim">No resolved caller: called through a trait, from a macro, or not at all</span>"#
            .to_string()
    } else {
        bullets(reached, SHOWN_ENTRIES, "more")
    };
    fact("Reached from", &reached)
}

/// One graph as an overview entry. A graph of a single function has
/// that function as its heading, without the count and the "Calls" list,
/// which would only repeat it. Repeated at the start of the graph's
/// section of changed items (`in_section`), as its structure only.
/// `home`: the crate it is listed under, when the graphs are grouped
/// by crate. `alone`: the only graph in its crate's box, whose heading
/// shows the same review state already.
pub fn graph_html(
    d: &Data,
    i: usize,
    n: usize,
    g: &Graph,
    home: Option<&str>,
    in_section: bool,
    alone: bool,
) -> String {
    let single = match (g.rows.as_slice(), g.roots.as_slice()) {
        ([row], [root]) if row.id == *root => d.item(root),
        _ => None,
    };
    let new = g
        .rows
        .iter()
        .filter(|r| d.item(&r.id).is_some_and(|it| it.status == Status::Added))
        .count();
    let count = match (g.rows.len(), new) {
        _ if single.is_some() => String::new(),
        (1, 1) => "new function".to_string(),
        (1, _) => "1 function changed".to_string(),
        (n, 0) => format!("{n} functions changed"),
        (n, k) if k == n => format!("{n} new functions"),
        (n, k) => format!("{n} functions changed, {k} new"),
    };
    let public = |r: &str| {
        if d.item(r).is_some_and(|it| d.in_public_api(it)) {
            r#" <span class="vis pub" title="Public API: other crates can call it">pub</span>"#
        } else {
            ""
        }
    };
    let head = match single {
        Some(it) => format!(
            "{}{}{} {} {}",
            item_link(d, &it.info.id),
            in_module(d, &it.info.module, home),
            public(&it.info.id),
            badge(it),
            api_tag(d, it)
        )
        .trim_end()
        .to_string(),
        None => roots_html(
            d,
            g,
            |r| format!("<code>{}</code>", esc_name(&d.display_name_of(r))),
            |r| public(r).to_string(),
        ),
    };
    let more_roots = more_roots_html(d, g);
    // Each row's module is named where it isn't that of its caller, the
    // row above it one level less deep, as in a file tree; a root's where
    // it isn't that of the root before it. The first root's always, since
    // the heading names none (see [`roots_html`]).
    let mut callers: Vec<Option<&str>> = vec![None];
    let near: Vec<Option<&str>> = g
        .rows
        .iter()
        .map(|r| {
            callers.truncate(r.depth + 1);
            let caller = callers.last().copied().flatten();
            let module = d.item(&r.id).map(|it| it.info.module.as_str());
            if r.depth == 0 {
                callers[0] = module;
            }
            callers.push(module);
            caller
        })
        .collect();
    let row = |(k, r): (usize, &Row)| {
        let Some(it) = d.item(&r.id) else {
            return String::new();
        };
        let via = r.via.as_deref().map_or(String::new(), |v| {
            format!(
                r#" <span class="dim">via</span> {}"#,
                plain_link(d, v, "Unchanged item in between")
            )
        });
        let via = match &r.impl_of {
            Some(ty) => {
                let why = format!(
                    "Listed here because the graph uses {}, not because the graph calls it",
                    esc(&d.display_name_of(ty))
                );
                match called_in(d, &r.id).first() {
                    Some(c) => {
                        let what = match d.item(c).map(|c| c.info.kind) {
                            Some(Kind::Static) => "static",
                            _ => "constant",
                        };
                        format!(
                            r#" <span class="dim" title="{why}">· called in</span> {}"#,
                            plain_link(
                                d,
                                c,
                                &format!("No function calls it, only the value of this {what}")
                            )
                        )
                    }
                    None => {
                        format!(r#" <span class="dim" title="{why}">· no resolved caller</span>"#)
                    }
                }
            }
            None => via,
        };
        format!(
            r#"<li style="--depth:{}">{}{}{}{}{via} {} {}</li>"#,
            r.depth.min(MAX_INDENT),
            change_mark(Some(it)),
            item_link(d, &r.id),
            match near[k] {
                None if r.depth == 0 => in_module(d, &it.info.module, home),
                near => elsewhere(d, &r.id, home, near),
            },
            if r.depth == 0 { public(&r.id) } else { "" },
            crate::data::test_tag_of(it),
            api_tag(d, it),
        )
    };
    let calls = if single.is_some() {
        String::new()
    } else {
        // Every call, unfolded: the calls are what the graph is about.
        let rows: String = g.rows.iter().enumerate().map(row).collect();
        fact("Calls", &format!(r#"<ul class="cg-tree">{rows}</ul>"#))
    };
    let (code, tests) = graph_ids(d, g);
    let state = if alone {
        String::new()
    } else {
        crate::review::split_group_html(&code, &tests)
    };
    let ids: Vec<&str> = code.iter().chain(&tests).copied().collect();
    let count = if count.is_empty() {
        String::new()
    } else {
        format!(r#"<span class="dim">{count}</span>"#)
    };
    let reached = entries_html(d, g, home);
    // A sketch of the graph on the canvas, but not on a phone, which opens
    // a graph in the call view instead. In the summary, or with one graph,
    // which the summary leaves out, at the start of its diffs.
    let sketch = if single.is_some() || crate::narrow() || (in_section && n > 1) {
        String::new()
    } else {
        let via: Vec<(&str, &str)> = g
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.via.is_some() && r.depth > 0)
            .filter_map(|(k, r)| {
                let caller = g.rows[..k].iter().rev().find(|c| c.depth + 1 == r.depth)?;
                Some((caller.id.as_str(), r.id.as_str()))
            })
            .collect();
        let rows: Vec<String> = g.rows.iter().map(|r| r.id.clone()).collect();
        crate::canvas::preview_html(d, i, &rows, &via)
    };
    let types = fact(
        "Types and constants",
        &bullets(
            changed_links_tagged(
                d,
                &g.own_types().cloned().collect::<Vec<_>>(),
                home,
                root_module(d, g),
                true,
            ),
            usize::MAX,
            "",
        ),
    );
    if in_section {
        // Under the section's heading, which names the graph: its types
        // and constants and its structure, in the order that the cards
        // below list them. Its tests follow as cards.
        return format!(
            r#"<div class="irow cgraph cgi-sum"><div class="cg-sub">{count}{state}</div><div class="cg-facts">{types}{calls}{reached}</div>{sketch}</div>"#,
        );
    }
    let (fold_class, fold_btn) = fold_html(&format!("g:{}", g.roots.join(",")), &ids, "graph");
    // The graph's number, so that its summary and its card of diffs can be
    // matched up.
    let number = format!(
        r#"<span class="gnum" title="Graph {0} of {n}">{0}</span>"#,
        i + 1
    );
    let test = test_label(d, g);
    format!(
        r#"<div class="irow cgraph{fold_class}" id="cgraph-{i}"><div class="ihead">{fold_btn}{number}{test}<span class="cg-roots">{head}{more_roots}</span></div>
        <div class="iacts"><a class="btn" data-cgitems="{i}" title="The graph's items with their diffs, further down">Diffs ▾</a><a class="btn" data-cgraph="{i}"{} title="{}">{}</a></div>
        <div class="cg-sub">{count}{state}</div>
        <div class="cg-facts">{calls}{types}{}{reached}</div>{sketch}</div>"#,
        crate::nav::href(&crate::nav::Route::Canvas(Some(
            crate::nav::OnCanvas::Items(g.rows.iter().map(|r| r.id.clone()).collect())
        ))),
        if crate::narrow() {
            "Show the root in the call view"
        } else {
            "Open the graph's functions on the canvas"
        },
        if crate::narrow() {
            "Calls ▸"
        } else {
            "Canvas ▸"
        },
        fact(
            "Tests",
            &tests_html(d, &g.tests, &g.helpers, home, root_module(d, g), true)
        ),
    )
}

/// The units that a graph's summary lists, whose review state it shows:
/// its functions and the types and constants only it uses, and apart from
/// those, its changed tests and test helpers. All of a graph of tests is
/// the latter.
fn graph_ids<'a>(d: &Data, g: &'a Graph) -> (Vec<&'a str>, Vec<&'a str>) {
    let (own_tests, code): (Vec<&str>, Vec<&str>) = g
        .rows
        .iter()
        .map(|r| r.id.as_str())
        .chain(g.own_types().map(String::as_str))
        .partition(|id| d.item(id).is_some_and(is_test));
    let tests = g
        .tests
        .iter()
        .chain(&g.helpers)
        .filter(|t| d.item(t).is_some_and(changed))
        .map(String::as_str);
    (code, own_tests.into_iter().chain(tests).collect())
}

thread_local! {
    /// The graph summaries and crate boxes of the overview that the reader
    /// unfolded (`true`) or folded (`false`), by key (see [`fold_html`]).
    /// Kept while the page is open, since the overview is drawn anew on
    /// every switch of tabs, but not across reloads: a fold remembered
    /// from the page of an earlier push could hide new changes.
    static FOLDS: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
}

/// The class and the toggle button of a foldable graph summary or crate
/// box (`what`) that lists units `ids`, by its `key`. It is folded when
/// the reader folded it, or in review mode when all of `ids` are
/// reviewed and the reader didn't unfold it. Like the reviewed sections
/// of diffs, that is decided when the overview is drawn, so that the
/// last mark doesn't fold the summary away under the pointer.
fn fold_html(key: &str, ids: &[&str], what: &str) -> (String, String) {
    let chosen = FOLDS.with(|f| f.borrow().get(key).copied());
    let done = crate::review::all_reviewed(ids.iter().copied());
    let class = match chosen {
        Some(true) => " cgf-open",
        Some(false) => " cgf-shut",
        None => "",
    };
    let class = format!("{class}{}", if done { " cgf-done" } else { "" });
    let folded = chosen.map_or(done && crate::review::is_on(), |open| !open);
    let button = format!(
        r#"<button class="cg-fold-btn" data-cg-fold="{}" aria-expanded="{}" title="Fold or unfold the {what}" aria-label="Fold or unfold the {what}">{}</button>"#,
        esc(key),
        !folded,
        crate::icons::CHEVRON_DOWN,
    );
    (class, button)
}

/// Whether graph summary or crate box `el` is folded (see [`fold_html`]).
fn is_folded(el: &Element) -> bool {
    let has = |c: &str| el.class_list().contains(c);
    let reviewing = crate::dom::document()
        .body()
        .is_some_and(|b| b.class_list().contains("reviewing"));
    has("cgf-shut") || (reviewing && has("cgf-done") && !has("cgf-open"))
}

/// Folds or unfolds graph summary or crate box `el`, and remembers it.
fn set_folded(el: &Element, folded: bool) {
    let Some(btn) = el
        .query_selector(":scope > .ihead > .cg-fold-btn, :scope > .cg-pkg-h > .cg-fold-btn")
        .ok()
        .flatten()
    else {
        return;
    };
    let key = crate::dom::data(&btn, "cg-fold").unwrap_or_default();
    FOLDS.with(|f| f.borrow_mut().insert(key, !folded));
    crate::dom::toggle_class(el, "cgf-open", !folded);
    crate::dom::toggle_class(el, "cgf-shut", folded);
    let _ = btn.set_attribute("aria-expanded", if folded { "false" } else { "true" });
}

/// A click on the fold button of a graph summary or crate box.
pub fn on_fold_click(btn: &Element) {
    if let Some(el) = crate::dom::closest(btn, ".irow.cgraph, .cg-pkg") {
        set_folded(&el, !is_folded(&el));
    }
}

/// Unfolds the graph summary or crate box that `el` is, and those it is
/// in, so that a jump to it shows it.
pub fn unfold_around(el: &Element) {
    let mut at = Some(el.clone());
    while let Some(el) = at {
        if el.matches(".irow.cgraph, .cg-pkg").unwrap_or(false) && is_folded(&el) {
            set_folded(&el, false);
        }
        at = el.parent_element();
    }
}

/// The box of the graphs `range` of package of crate `k`, which hold
/// `body`: its title, the number of graphs and their review state.
fn package_html(
    d: &Data,
    gs: &Graphs,
    k: &str,
    range: std::ops::Range<usize>,
    body: &str,
) -> String {
    let n = range.len();
    let (mut code, mut tests): (Vec<&str>, Vec<&str>) =
        gs.graphs[range]
            .iter()
            .fold(Default::default(), |(mut code, mut tests), g| {
                let (c, t) = graph_ids(d, g);
                code.extend(c);
                tests.extend(t);
                (code, tests)
            });
    // A test can reach several of the graphs.
    for ids in [&mut code, &mut tests] {
        ids.sort_unstable();
        ids.dedup();
    }
    let ids: Vec<&str> = code.iter().chain(&tests).copied().collect();
    let (class, button) = fold_html(&format!("p:{}", package_of(d, k)), &ids, "crate's graphs");
    format!(
        r#"<section class="cg-pkg{class}"><div class="cg-pkg-h">{button}<span class="cg-pkg-title">{}</span><span class="cg-pkg-sub"><span class="dim">{n} graph{}</span>{}</span></div>{body}</section>"#,
        box_title_html(d, gs, k),
        if n == 1 { "" } else { "s" },
        crate::review::split_group_html(&code, &tests),
    )
}

/// The tests that reach a graph: the changed ones and the changed test
/// helpers they call by name, the unchanged ones folded, since a widely
/// used function can be reached by dozens of them.
fn tests_html(
    d: &Data,
    tests: &[String],
    helpers: &[String],
    home: Option<&str>,
    near: Option<&str>,
    marks: bool,
) -> String {
    if tests.is_empty() {
        return String::new();
    }
    let (changed_tests, unchanged): (Vec<String>, Vec<String>) = tests
        .iter()
        .cloned()
        .partition(|id| d.item(id).is_some_and(changed));
    let mut entries = changed_links_tagged(d, &changed_tests, home, near, marks);
    entries.extend(
        changed_links_tagged(d, helpers, home, near, marks)
            .into_iter()
            .map(|l| format!(r#"{l} <span class="dim">helper</span>"#)),
    );
    let shown = entries.len();
    entries.extend(unchanged.iter().map(|id| {
        let mark = if marks {
            change_mark(None)
        } else {
            String::new()
        };
        mark + &plain_link(d, id, "Unchanged test function") + &elsewhere(d, id, home, near)
    }));
    let more = if shown == 0 {
        "tests, all unchanged"
    } else {
        "unchanged tests"
    };
    // A lone unchanged test isn't worth folding.
    let shown = if entries.len() == shown + 1 {
        entries.len()
    } else {
        shown
    };
    bullets(entries, shown, more)
}

/// The overview's section. Empty without changed Rust items.
pub fn overview_html(d: &Data, gs: &Graphs) -> String {
    let fns: usize = gs.graphs.iter().map(|g| g.rows.len()).sum();
    if gs.graphs.is_empty() && gs.tests.is_empty() && gs.other.is_empty() && gs.removed.is_empty() {
        return String::new();
    }
    let new = gs
        .graphs
        .iter()
        .flat_map(|g| &g.rows)
        .filter(|r| d.item(&r.id).is_some_and(|it| it.status == Status::Added))
        .count();
    let note = match gs.graphs.len() {
        0 => "no function changed".to_string(),
        n => format!(
            "{} · {fns} function{} changed{}",
            // A single graph is shown with its diffs only: say where.
            if n == 1 {
                "1 graph, shown with its diffs below".to_string()
            } else {
                format!("{n} graphs")
            },
            if fns == 1 { "" } else { "s" },
            if new > 0 {
                format!(", {new} new")
            } else {
                String::new()
            }
        ),
    };
    // When grouped, each package's graphs are in a box of their own, under
    // its name, and those of each of its targets under the target's.
    let n = gs.graphs.len();
    let mut graphs = String::new();
    // A single graph is left out: the heading of its diffs below shows
    // the same, with its sketch.
    let mut start = if n == 1 { n } else { 0 };
    while start < n {
        // The graphs of a package (all of them when not grouped): up to
        // the next package heading.
        let end = match gs.home(start) {
            Some(_) => (start + 1..n)
                .find(|&j| heads(d, gs, j, Some(j - 1)).0)
                .unwrap_or(n),
            None => n,
        };
        let mut body = String::new();
        for i in start..end {
            let home = gs.home(i);
            if let ((_, true), Some(h)) = (heads(d, gs, i, i.checked_sub(1)), home) {
                body.push_str(&format!(
                    r#"<div class="cg-tgt">{}</div>"#,
                    target_html(d, h)
                ));
            }
            let alone = home.is_some() && end - start == 1;
            body.push_str(&graph_html(d, i, n, &gs.graphs[i], home, false, alone));
        }
        match gs.home(start) {
            Some(h) => graphs.push_str(&package_html(d, gs, h, start..end, &body)),
            None => graphs.push_str(&body),
        }
        start = end;
    }
    // When grouped, the lists after the graphs name each item's crate.
    let place = gs.by_crate.then_some("");
    let extra = |label: &str, ids: &[String], what: &str| {
        if ids.is_empty() {
            return String::new();
        }
        format!(
            r#"<div class="irow cgraph cg-extra"><div class="ihead"><span class="cg-title">{label}</span><span class="dim">{what}</span></div><div class="cg-sub"><span class="rv-group">{}</span></div><div class="cg-facts">{}</div></div>"#,
            crate::review::group_html(ids.iter().map(String::as_str)),
            bullets(changed_links(d, ids, place, None), usize::MAX, "")
        )
    };
    let tests = if gs.tests.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="irow cgraph cg-extra"><div class="ihead"><span class="cg-title">Other changed tests</span><span class="dim">reach no graph</span></div><div class="cg-sub"><span class="rv-group">{}</span></div><div class="cg-facts">{}</div></div>"#,
            crate::review::group_html(gs.tests.iter().map(String::as_str)),
            tests_by_module_html(d, &gs.tests, gs.by_crate)
        )
    };
    // The tests last, after the changes to the code they test.
    let extras = shared_html(d, gs)
        + &extra(
            "Other changed types and constants",
            &gs.other,
            "used by no graph",
        )
        + &extra("Removed", &gs.removed, "")
        + &tests;
    if graphs.is_empty() && extras.is_empty() {
        return String::new();
    }
    format!(
        r#"<h2>{} <span class="h-note">{note}</span> {}</h2>{graphs}{extras}"#,
        // Without the graph, the lists below are no summary "by call graph".
        if n == 1 {
            "Summary"
        } else {
            "Summary by call graph"
        },
        crate::help::html(if gs.by_crate {
            "Each graph starts at a changed function that no other changed function calls and lists the changed functions it reaches, in call order. Graphs that share a function are merged. Tests are listed with the graphs they reach. Only a changed test that reaches none starts a graph of its own, with the changed helpers it calls. A graph of more than 40 functions is split at the functions that a part of it is reached only through. The graphs are grouped by the Cargo package and target (library, binary, example, test, bench) of the function they start at; a function of another crate is named with its crate."
        } else {
            "Each graph starts at a changed function that no other changed function calls and lists the changed functions it reaches, in call order. Graphs that share a function are merged. Tests are listed with the graphs they reach. Only a changed test that reaches none starts a graph of its own, with the changed helpers it calls. A graph of more than 40 functions is split at the functions that a part of it is reached only through."
        }),
    )
}

/// The types and constants that several graphs use, each with the
/// numbers of those graphs.
fn shared_html(d: &Data, gs: &Graphs) -> String {
    if gs.shared.is_empty() {
        return String::new();
    }
    let rows: Vec<String> = changed_links(d, &gs.shared, gs.by_crate.then_some(""), None)
        .into_iter()
        .zip(&gs.shared)
        .map(|(link, id)| format!("{link} {}", used_by_html(gs, id, "cgraph-summary")))
        .collect();
    format!(
        r#"<div class="irow cgraph cg-extra" id="cgraph-shared"><div class="ihead"><span class="cg-title">Used by several graphs</span><span class="dim">changed types and constants</span></div><div class="cg-sub"><span class="rv-group">{}</span></div><div class="cg-facts">{}</div></div>"#,
        crate::review::group_html(gs.shared.iter().map(String::as_str)),
        bullets(rows, usize::MAX, "")
    )
}

/// "used by graphs 1, 3": the graphs that use shared type `id`, each a
/// link that goes to it by the `data-` attribute `attr` (to the graph's
/// summary or its diffs).
pub fn used_by_html(gs: &Graphs, id: &str, attr: &str) -> String {
    let users = gs.users(id);
    let links: Vec<String> = users
        .iter()
        // Not `.ref`, which is for items and would get an item's tooltip.
        .map(|i| {
            format!(
                r#"<a class="cg-num" data-{attr}="{i}" title="Graph {0}">{0}</a>"#,
                i + 1
            )
        })
        .collect();
    format!(
        r#"<span class="cg-users"><span class="dim">used by graph{}</span> {}</span>"#,
        if users.len() == 1 { "" } else { "s" },
        links.join(", ")
    )
}

/// The index of the graph that lists item `id`: as a function, or among
/// the types and constants, or the changed tests and test helpers that
/// reach it.
/// On hover over a box of a graph's sketch or a function in its Calls
/// list, marks both, and in the sketch the lines of its calls and the
/// boxes at their other ends.
pub fn sketch_hover(el: &Element) {
    for h in crate::dom::query_all(".sk-hot") {
        crate::dom::toggle_class(&h, "sk-hot", false);
    }
    for h in crate::dom::query_all(".sk-linked") {
        crate::dom::toggle_class(&h, "sk-linked", false);
    }
    let Some(on) = crate::dom::closest(el, ".cg-sketch [data-id], .cgraph .cg-tree a.ref[data-id]")
    else {
        return;
    };
    let (Some(id), Some(graph)) = (
        crate::dom::data(&on, "id"),
        crate::dom::closest(&on, ".cgraph"),
    ) else {
        return;
    };
    if graph.query_selector(".cg-sketch").ok().flatten().is_none() {
        return;
    }
    let graph: web_sys::Node = graph.into();
    let mut n = None;
    for x in crate::dom::query_all_in(&graph, ".cg-sketch [data-id], .cg-tree a.ref[data-id]") {
        if crate::dom::data(&x, "id").as_deref() == Some(id.as_str()) {
            crate::dom::toggle_class(&x, "sk-hot", true);
            n = n.or(crate::dom::data(&x, "n"));
        }
    }
    let Some(n) = n else { return };
    let mut linked = Vec::new();
    for line in crate::dom::query_all_in(&graph, ".cg-sketch path[data-a]") {
        let (a, b) = (crate::dom::data(&line, "a"), crate::dom::data(&line, "b"));
        if a.as_ref() == Some(&n) || b.as_ref() == Some(&n) {
            crate::dom::toggle_class(&line, "sk-hot", true);
            // Drawn last, over the gray lines that share its lane.
            if let Some(parent) = line.parent_node() {
                let _ = parent.append_child(&line);
            }
            linked.extend(if a.as_ref() == Some(&n) { b } else { a });
        }
    }
    for x in crate::dom::query_all_in(&graph, ".cg-sketch .sk-card[data-n]") {
        if crate::dom::data(&x, "n").is_some_and(|m| m != n && linked.contains(&m)) {
            crate::dom::toggle_class(&x, "sk-linked", true);
        }
    }
}

pub fn graph_of(d: &Data, id: &str) -> Option<usize> {
    graphs(d).graphs.iter().position(|g| lists(g, id))
}

/// Whether one of the graphs lists both item `id` and one of `others`.
pub fn shares_graph(d: &Data, id: &str, others: &HashSet<String>) -> bool {
    graphs(d)
        .graphs
        .iter()
        .any(|g| lists(g, id) && others.iter().any(|o| lists(g, o)))
}

/// Whether graph `g` lists item `id` (see [`graph_of`]).
fn lists(g: &Graph, id: &str) -> bool {
    g.rows.iter().any(|r| r.id == id)
        || g.types.iter().any(|t| t == id)
        || g.tests.iter().any(|t| t == id)
        || g.helpers.iter().any(|t| t == id)
}

/// The functions of the `i`th graph, for the canvas.
pub fn graph_items(d: &Data, i: usize) -> Vec<String> {
    graphs(d)
        .graphs
        .into_iter()
        .nth(i)
        .map_or(Vec::new(), |g| g.rows.into_iter().map(|r| r.id).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Call, ItemInfo, Meta, Output};

    fn item(id: &str, kind: Kind, public: bool, status: Status, calls: &[&str]) -> (String, Item) {
        let info = ItemInfo {
            id: id.into(),
            kind,
            name: id.rsplit("::").next().unwrap().into(),
            module: "c".into(),
            public,
            calls: calls.iter().map(|t| Call { to: t.to_string() }).collect(),
            ..Default::default()
        };
        (
            id.into(),
            Item {
                info,
                status,
                ..Default::default()
            },
        )
    }

    fn f(id: &str, status: Status, calls: &[&str]) -> (String, Item) {
        item(id, Kind::Fn, false, status, calls)
    }

    fn data(items: Vec<(String, Item)>) -> Data {
        Data::new(Output {
            meta: Meta::default(),
            crates: vec!["c".into()],
            items: items.into_iter().collect(),
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    fn roots(g: &Graphs) -> Vec<Vec<&str>> {
        g.graphs
            .iter()
            .map(|g| g.roots.iter().map(String::as_str).collect())
            .collect()
    }

    #[test]
    fn calls_on_changed_lines_come_first() {
        use Status::*;
        // `run` calls `old` on an unchanged line and `new` on an added one,
        // below it; `old` calls `deep`.
        let mut run = f("c::run", Changed, &["c::old", "c::new"]);
        for (pos, to) in [("11:4", "c::old"), ("13:4", "c::new")] {
            run.1.info.source_refs.insert(
                pos.into(),
                model::Ref {
                    id: Some(to.into()),
                    path: to.into(),
                    member: None,
                },
            );
        }
        // An item's source starts at its line, without a hunk header.
        run.1.info.line = 10;
        run.1.source = [
            (' ', "fn run() {"),
            (' ', "    old();"),
            (' ', "    // keep"),
            ('+', "    new();"),
            (' ', "}"),
        ]
        .into_iter()
        .map(|(t, l)| model::SourceLine(t, l.into()))
        .collect();
        let d = data(vec![
            run,
            f("c::old", Changed, &["c::deep"]),
            f("c::deep", Changed, &[]),
            f("c::new", Added, &[]),
        ]);
        let gs = graphs(&d);
        let rows: Vec<&str> = gs.graphs[0].rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(rows, vec!["c::run", "c::new", "c::old", "c::deep"]);
    }

    #[test]
    fn graphs_start_at_the_topmost_changed_function() {
        use Status::*;
        let mut test = f("c::tests::t", Added, &["c::save"]);
        test.1.info.test = true;
        let d = data(vec![
            item(
                "c::start",
                Kind::Fn,
                true,
                Unchanged,
                &["c::on_change", "c::lone"],
            ),
            f("c::on_change", Changed, &["c::from_name", "c::save"]),
            f("c::from_name", Added, &["c::name"]),
            f("c::name", Added, &[]),
            // Unchanged in between: still one graph.
            f("c::save", Unchanged, &["c::encode"]),
            f("c::encode", Changed, &["c::name"]),
            f("c::lone", Changed, &[]),
            test,
        ]);
        let gs = graphs(&d);
        assert_eq!(roots(&gs), vec![vec!["c::on_change"], vec!["c::lone"]]);
        let g = &gs.graphs[0];
        let rows: Vec<(&str, usize, Option<&str>)> = g
            .rows
            .iter()
            .map(|r| (r.id.as_str(), r.depth, r.via.as_deref()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("c::on_change", 0, None),
                ("c::from_name", 1, None),
                ("c::name", 2, None),
                ("c::encode", 1, Some("c::save")),
            ]
        );
        assert_eq!(g.tests, vec!["c::tests::t"]);
        assert_eq!(entries(&d, g), vec![vec!["c::start", "c::on_change"]]);
        assert!(gs.tests.is_empty());
    }

    /// `c::main` calling parts `c::p0` to `c::p4`, each of which calls
    /// eight functions of its own: 46 functions. `c::p0_0` and `c::p1_0`
    /// both call `c::shared`, and use type `c::Ty`.
    fn large_graph() -> Vec<(String, Item)> {
        use Status::*;
        let mut items = Vec::new();
        let parts: Vec<String> = (0..5).map(|i| format!("c::p{i}")).collect();
        let part_refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        items.push(f("c::main", Changed, &part_refs));
        for p in &parts {
            let own: Vec<String> = (0..8).map(|j| format!("{p}_{j}")).collect();
            let own_refs: Vec<&str> = own.iter().map(String::as_str).collect();
            items.push(f(p, Added, &own_refs));
            for o in &own {
                let shared = o == "c::p0_0" || o == "c::p1_0";
                let mut it = f(o, Added, if shared { &["c::shared"] } else { &[] });
                if shared {
                    it.1.info.uses.insert(model::Use {
                        to: "c::Ty".into(),
                        ctx: model::UseCtx::Body,
                    });
                }
                items.push(it);
            }
        }
        items.push(f("c::shared", Added, &[]));
        items.push(item("c::Ty", Kind::Struct, false, Added, &[]));
        items
    }

    #[test]
    fn graphs_too_large_split_at_functions_only_one_reaches() {
        let d = data(large_graph());
        let gs = graphs(&d);
        // `c::shared`, which two parts reach, is a graph of its own, after
        // the parts.
        assert_eq!(
            roots(&gs),
            vec![
                vec!["c::main"],
                vec!["c::p0"],
                vec!["c::p1"],
                vec!["c::p2"],
                vec!["c::p3"],
                vec!["c::p4"],
                vec!["c::shared"],
            ]
        );
        assert_eq!(gs.graphs[0].rows.len(), 1);
        assert!(gs.graphs[1..6].iter().all(|g| g.rows.len() == 9));
        assert!(gs.graphs.iter().all(|g| g.family == gs.graphs[0].family));
        // Used by two parts of one graph: listed under the first, not as
        // shared by several graphs.
        assert_eq!(gs.graphs[1].types, vec!["c::Ty"]);
        assert!(gs.graphs[2].types.is_empty());
        assert!(gs.shared.is_empty());
    }

    #[test]
    fn graphs_up_to_the_limit_stay_whole() {
        // Without `c::p4` and its functions: 37 functions.
        let items = large_graph()
            .into_iter()
            .filter(|(id, _)| !id.starts_with("c::p4"))
            .collect();
        let gs = graphs(&data(items));
        assert_eq!(roots(&gs), vec![vec!["c::main"]]);
        assert_eq!(gs.graphs[0].rows.len(), 38);
    }

    #[test]
    fn tests_of_a_split_graph_are_listed_under_the_part_they_reach_first() {
        use Status::*;
        let mut items = large_graph();
        let mut of_main = f("c::tests::of_main", Added, &["c::main"]);
        of_main.1.info.test = true;
        let mut of_part = f("c::tests::of_part", Added, &["c::p2_3"]);
        of_part.1.info.test = true;
        items.extend([of_main, of_part]);
        let gs = graphs(&data(items));
        let tests: Vec<&[String]> = gs.graphs.iter().map(|g| g.tests.as_slice()).collect();
        assert_eq!(tests[0], ["c::tests::of_main"]);
        assert_eq!(tests[3], ["c::tests::of_part"]);
        assert_eq!(tests.iter().filter(|t| !t.is_empty()).count(), 2);
    }

    #[test]
    fn graphs_sharing_a_function_merge_but_types_dont_merge_them() {
        use Status::*;
        let d = data(vec![
            f("c::a", Changed, &["c::shared"]),
            f("c::b", Changed, &["c::shared"]),
            f("c::shared", Changed, &[]),
            f("c::x", Changed, &[]),
            f("c::y", Changed, &[]),
            item("c::Ty", Kind::Struct, false, Changed, &[]),
            item("c::Unused", Kind::Struct, false, Added, &[]),
        ]);
        let mut d = d;
        for id in ["c::x", "c::y"] {
            let it = d.out.items.get_mut(id).unwrap();
            it.info.uses.insert(model::Use {
                to: "c::Ty".into(),
                ctx: model::UseCtx::Body,
            });
        }
        let d = data(d.out.items.clone().into_iter().collect());
        let gs = graphs(&d);
        assert_eq!(
            roots(&gs),
            vec![vec!["c::a", "c::b"], vec!["c::x"], vec!["c::y"]]
        );
        assert_eq!(gs.graphs[1].types, vec!["c::Ty"]);
        assert_eq!(gs.graphs[2].types, vec!["c::Ty"]);
        // Used by two graphs: listed once, apart from them.
        assert_eq!(gs.shared, vec!["c::Ty"]);
        assert_eq!(gs.users("c::Ty"), vec![1, 2]);
        assert_eq!(gs.graphs[1].own_types().count(), 0);
        assert_eq!(gs.other, vec!["c::Unused"]);
    }

    #[test]
    fn types_bring_the_changed_types_they_use() {
        use Status::*;
        let mut d = data(vec![
            f("c::load", Changed, &[]),
            item("c::Task", Kind::TypeAlias, false, Changed, &[]),
            item("c::Early", Kind::Struct, false, Changed, &[]),
            item("c::Inner", Kind::TypeAlias, false, Added, &[]),
            item("c::Leaf", Kind::Struct, false, Added, &[]),
            item("c::Plain", Kind::Struct, false, Unchanged, &[]),
        ]);
        let mut uses = |from: &str, to: &[&str]| {
            let it = d.out.items.get_mut(from).unwrap();
            for t in to {
                it.info.uses.insert(model::Use {
                    to: t.to_string(),
                    ctx: model::UseCtx::Signature,
                });
            }
        };
        uses("c::load", &["c::Task", "c::Early"]);
        // A cycle, and an unchanged type that isn't listed.
        uses("c::Task", &["c::Inner", "c::Plain"]);
        uses("c::Inner", &["c::Leaf", "c::Task"]);
        let d = data(d.out.items.clone().into_iter().collect());
        let gs = graphs(&d);
        assert_eq!(
            gs.graphs[0].types,
            vec!["c::Early", "c::Task", "c::Inner", "c::Leaf"]
        );
        assert!(gs.other.is_empty(), "{:?}", gs.other);
    }

    #[test]
    fn test_helpers_go_with_the_tests_that_call_them() {
        use Status::*;
        let mut test = f("c::tests::t", Changed, &["c::tests::decode", "c::run"]);
        test.1.info.test = true;
        let mut helper = f("c::tests::decode", Added, &[]);
        helper.1.info.test_only = true;
        let mut lone = f("c::tests::lone_helper", Added, &[]);
        lone.1.info.test_only = true;
        let d = data(vec![f("c::run", Changed, &[]), test, helper, lone]);
        let gs = graphs(&d);
        assert_eq!(gs.graphs[0].tests, vec!["c::tests::t"]);
        assert_eq!(gs.graphs[0].helpers, vec!["c::tests::decode"]);
        assert_eq!(gs.tests, vec!["c::tests::lone_helper"]);
    }

    /// The helpers in an integration test, which the analysis doesn't mark,
    /// are labeled too, apart from the tests.
    #[test]
    fn test_code_is_labeled() {
        use Status::*;
        let d = data(vec![
            f("c::run", Added, &[]),
            test_fn("test:e2e::restart", Added, &["test:e2e::start"]),
            f("test:e2e::start", Added, &[]),
        ]);
        let label = |id: &str| crate::data::test_label(d.item(id).unwrap());
        assert_eq!(label("test:e2e::restart"), crate::data::test_tag());
        assert!(label("test:e2e::start").contains(">test-only</span>"));
        assert_eq!(label("c::run"), "");

        let gs = graphs(&d);
        let labels: Vec<_> = gs
            .graphs
            .iter()
            .map(|g| (g.roots[0].as_str(), test_label(&d, g)))
            .collect();
        assert_eq!(
            labels,
            vec![
                ("c::run", ""),
                ("test:e2e::restart", crate::data::test_tag())
            ]
        );
    }

    fn test_fn(id: &str, status: Status, calls: &[&str]) -> (String, Item) {
        let mut t = f(id, status, calls);
        t.1.info.test = true;
        t
    }

    /// An end-to-end test that calls no changed code outside its target
    /// makes a graph with the changed helpers it calls, rather than each
    /// helper one of its own.
    #[test]
    fn tests_that_reach_no_graph_start_one_with_their_helpers() {
        use Status::*;
        let mut restart = test_fn(
            "test:e2e::restart",
            Added,
            &["test:e2e::build", "test:e2e::count_lines"],
        );
        restart.1.info.uses.insert(model::Use {
            to: "test:e2e::Cleanup".into(),
            ctx: model::UseCtx::Body,
        });
        // `impl Drop for Cleanup`, which nothing calls.
        let mut drop = item("test:e2e::Cleanup::drop", Kind::Method, false, Changed, &[]);
        drop.1.info.self_ty = Some("test:e2e::Cleanup".into());
        drop.1.info.trait_ref = Some(model::Ref {
            id: None,
            path: "Drop".into(),
            member: None,
        });
        let d = data(vec![
            f("c::run", Changed, &[]),
            restart,
            f("test:e2e::build", Changed, &[]),
            f("test:e2e::count_lines", Added, &[]),
            item("test:e2e::Cleanup", Kind::Struct, false, Changed, &[]),
            drop,
            test_fn("test:e2e::old", Unchanged, &["test:e2e::build"]),
            // Shares nothing with another changed function.
            test_fn("test:e2e::lone", Added, &[]),
        ]);
        let gs = graphs(&d);
        assert_eq!(roots(&gs), vec![vec!["c::run"], vec!["test:e2e::restart"]]);
        let g = &gs.graphs[1];
        let rows: Vec<(&str, usize)> = g.rows.iter().map(|r| (r.id.as_str(), r.depth)).collect();
        assert_eq!(
            rows,
            vec![
                ("test:e2e::restart", 0),
                ("test:e2e::build", 1),
                ("test:e2e::count_lines", 1),
                ("test:e2e::Cleanup::drop", 0),
            ]
        );
        assert_eq!(g.types, vec!["test:e2e::Cleanup"]);
        // Its own test isn't listed again.
        assert_eq!(g.tests, vec!["test:e2e::old"]);
        assert_eq!(gs.tests, vec!["test:e2e::lone"]);
        assert!(gs.other.is_empty(), "{:?}", gs.other);
        // All of it counts as tests in the review state.
        let (code, tests) = graph_ids(&d, g);
        assert!(code.is_empty(), "{code:?}");
        assert_eq!(tests.len(), 5);
    }

    /// The helpers of an integration test that calls changed code go with
    /// the test, under the graph of that code.
    #[test]
    fn integration_test_helpers_dont_join_the_code_they_test() {
        use Status::*;
        let d = data(vec![
            f("c::run", Changed, &[]),
            test_fn(
                "test:it::works",
                Added,
                &["test:it::start", "test:it::check"],
            ),
            f("test:it::start", Added, &["c::run"]),
            f("test:it::check", Added, &[]),
        ]);
        let gs = graphs(&d);
        assert_eq!(roots(&gs), vec![vec!["c::run"]]);
        assert_eq!(gs.graphs[0].rows.len(), 1);
        assert_eq!(gs.graphs[0].tests, vec!["test:it::works"]);
        assert_eq!(
            gs.graphs[0].helpers,
            vec!["test:it::check", "test:it::start"]
        );
        assert!(gs.tests.is_empty(), "{:?}", gs.tests);
    }

    #[test]
    fn uncalled_trait_impl_methods_join_the_first_graph_that_uses_their_type() {
        use Status::*;
        let method = |id: &str, ty: &str, calls: &[&str]| {
            let (id, mut it) = item(id, Kind::Method, false, Changed, calls);
            it.info.trait_ref = Some(model::Ref {
                id: None,
                path: "core::fmt::Display".into(),
                member: None,
            });
            it.info.self_ty = Some(ty.into());
            (id, it)
        };
        let mut d = data(vec![
            f("c::a", Changed, &["c::a2"]),
            f("c::a2", Changed, &[]),
            f("c::b", Changed, &[]),
            item("c::Ty", Kind::Struct, false, Changed, &[]),
            method("c::Ty::<impl Display>::fmt", "c::Ty", &["c::render"]),
            f("c::render", Changed, &[]),
            // Called by a resolved call: a graph of its own as before.
            method("c::Ty::<impl From<u8>>::from", "c::Ty", &[]),
            f("c::make", Changed, &["c::Ty::<impl From<u8>>::from"]),
            // Its type is used by no other graph.
            item("c::Lone", Kind::Struct, false, Added, &[]),
            method("c::Lone::<impl Display>::fmt", "c::Lone", &[]),
        ]);
        for id in ["c::a2", "c::b", "c::Ty::<impl Display>::fmt"] {
            let it = d.out.items.get_mut(id).unwrap();
            it.info.uses.insert(model::Use {
                to: "c::Ty".into(),
                ctx: model::UseCtx::Body,
            });
        }
        let it = d.out.items.get_mut("c::Lone::<impl Display>::fmt").unwrap();
        it.info.uses.insert(model::Use {
            to: "c::Lone".into(),
            ctx: model::UseCtx::Body,
        });
        let d = data(d.out.items.clone().into_iter().collect());
        let gs = graphs(&d);
        assert_eq!(
            roots(&gs),
            vec![
                vec!["c::a"],
                vec!["c::make"],
                vec!["c::Lone::<impl Display>::fmt"],
                vec!["c::b"],
            ]
        );
        let rows: Vec<(&str, usize, Option<&str>)> = gs.graphs[0]
            .rows
            .iter()
            .map(|r| (r.id.as_str(), r.depth, r.impl_of.as_deref()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("c::a", 0, None),
                ("c::a2", 1, None),
                ("c::Ty::<impl Display>::fmt", 0, Some("c::Ty")),
                ("c::render", 1, None),
            ]
        );
        assert_eq!(gs.graphs[0].types, vec!["c::Ty"]);
        assert_eq!(gs.graphs[2].types, vec!["c::Lone"]);
    }

    #[test]
    fn uncalled_methods_of_a_changed_type_join_a_graph_that_uses_it() {
        use Status::*;
        let method = |id: &str, ty: &str, status: Status| {
            let (id, mut it) = item(id, Kind::Method, false, status, &[]);
            it.info.self_ty = Some(ty.into());
            it.info.parent = Some(ty.into());
            (id, it)
        };
        let uses = |(id, mut it): (String, Item), to: &str| {
            it.info.uses.insert(model::Use {
                to: to.into(),
                ctx: model::UseCtx::Body,
            });
            (id, it)
        };
        let d = data(vec![
            uses(f("c::a", Changed, &[]), "c::Hook"),
            uses(f("c::b", Changed, &[]), "c::HOOK"),
            item("c::Hook", Kind::Struct, false, Added, &[]),
            // Called only in a constant's value, which the second graph
            // uses: listed there rather than in the first graph.
            method("c::Hook::new", "c::Hook", Added),
            uses(
                item("c::HOOK", Kind::Const, false, Added, &["c::Hook::new"]),
                "c::Hook",
            ),
            // Called by no one: listed in the first graph that uses its
            // type, here by calling another of its methods.
            method("c::Hook::reset", "c::Hook", Added),
            // A function calls it: a graph of its own as before.
            method("c::Hook::run", "c::Hook", Added),
            f("c::start", Changed, &["c::Hook::run"]),
            // Its type is unchanged, so no graph lists the type.
            method("c::Old::new", "c::Old", Changed),
            item("c::Old", Kind::Struct, false, Unchanged, &[]),
        ]);
        let gs = graphs(&d);
        assert_eq!(
            roots(&gs),
            vec![
                vec!["c::start"],
                vec!["c::Old::new"],
                vec!["c::a"],
                vec!["c::b"],
            ]
        );
        let rows = |g: &Graph| -> Vec<(String, Option<String>)> {
            g.rows
                .iter()
                .map(|r| (r.id.clone(), r.impl_of.clone()))
                .collect()
        };
        let own = |id: &str| (id.to_string(), None);
        let of_hook = |id: &str| (id.to_string(), Some("c::Hook".to_string()));
        assert_eq!(rows(&gs.graphs[2]), vec![own("c::a")]);
        assert_eq!(
            rows(&gs.graphs[3]),
            vec![own("c::b"), of_hook("c::Hook::new")]
        );
        assert_eq!(
            rows(&gs.graphs[0]),
            vec![
                own("c::start"),
                own("c::Hook::run"),
                of_hook("c::Hook::reset")
            ]
        );
        // The listing puts them right after the type.
        let sections = crate::listing::sections(&d, &gs);
        let group = sections
            .iter()
            .flat_map(|s| &s.groups)
            .find(|g| g[0] == "c::Hook")
            .unwrap();
        assert_eq!(group, &["c::Hook", "c::Hook::new", "c::Hook::reset"]);
    }

    #[test]
    fn a_cycle_has_one_root() {
        use Status::*;
        let d = data(vec![
            f("c::a", Changed, &["c::b"]),
            f("c::b", Changed, &["c::a"]),
        ]);
        let gs = graphs(&d);
        assert_eq!(roots(&gs), vec![vec!["c::a"]]);
        assert_eq!(gs.graphs[0].rows.len(), 2);
    }

    /// Items of several crates: their ids start with their crate, and
    /// each crate root is a module of its own.
    fn workspace(crates: &[&str], items: Vec<(String, Item)>) -> Data {
        let mut items = items;
        for (id, it) in &mut items {
            it.info.module = crate_of(id).into();
        }
        for c in crates {
            let mut root = item(c, Kind::Mod, true, Status::Unchanged, &[]);
            root.1.info.module = c.to_string();
            items.push(root);
        }
        Data::new(Output {
            meta: Meta::default(),
            crates: crates.iter().map(|c| c.to_string()).collect(),
            items: items.into_iter().collect(),
            externals: Default::default(),
            files: Vec::new(),
            warnings: Vec::new(),
            semver_checks: None,
        })
    }

    #[test]
    fn graphs_of_one_crate_are_listed_together() {
        use Status::*;
        let d = workspace(
            &["core", "bin:tool", "example:demo"],
            vec![
                f("core::big", Changed, &["core::a", "core::b"]),
                f("core::a", Changed, &[]),
                f("core::b", Changed, &[]),
                f("bin:tool::main", Changed, &["bin:tool::run"]),
                f("bin:tool::run", Changed, &[]),
                f("example:demo::main", Changed, &[]),
                f("core::small", Changed, &[]),
            ],
        );
        let gs = graphs(&d);
        assert!(gs.by_crate);
        // By size, then `core::small` joins the other graph of `core`.
        assert_eq!(
            roots(&gs),
            vec![
                vec!["core::big"],
                vec!["core::small"],
                vec!["bin:tool::main"],
                vec!["example:demo::main"],
            ]
        );
        assert_eq!(gs.home(2), Some("bin:tool"));
    }

    #[test]
    fn one_crate_keeps_a_flat_list() {
        use Status::*;
        let d = workspace(
            &["core", "test:e2e"],
            vec![f("core::a", Changed, &[]), f("core::b", Changed, &[])],
        );
        let gs = graphs(&d);
        assert!(!gs.by_crate);
        assert_eq!(gs.home(0), None);
        // Several libraries: their names say which crate a graph is in.
        let d = workspace(&["core", "util"], vec![f("core::a", Changed, &[])]);
        assert!(graphs(&d).by_crate);
    }

    #[test]
    fn modules_are_named_relative_to_the_graphs_crate() {
        let d = workspace(&["core", "bin:tool"], Vec::new());
        // The text without the tags.
        let text = |m: &str, home: Option<&str>| {
            let mut out = String::new();
            let mut in_tag = false;
            for c in in_module(&d, m, home).chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    c if !in_tag => out.push(c),
                    _ => {}
                }
            }
            out.trim().to_string()
        };
        assert_eq!(text("core::parser", Some("core")), "in parser");
        assert_eq!(text("core", Some("core")), "");
        assert_eq!(text("bin:tool", Some("core")), "in tool bin");
        assert_eq!(text("bin:tool::cli", Some("core")), "in tool::cli bin");
        assert_eq!(text("core::parser", Some("bin:tool")), "in core::parser");
        // Not grouped: as before.
        assert_eq!(text("core", None), "");
        assert_eq!(text("bin:tool", None), "");
    }

    #[test]
    fn graphs_are_grouped_by_package_then_target() {
        use Status::*;
        let mut d = workspace(
            &["core", "test:e2e", "bin:filter", "bin:core_cli"],
            vec![
                f("bin:filter::main", Changed, &["bin:filter::run"]),
                f("bin:filter::run", Changed, &[]),
                f("test:e2e::run_all", Changed, &["test:e2e::setup"]),
                f("test:e2e::setup", Changed, &[]),
                f("core::a", Changed, &[]),
                f("bin:core_cli::main", Changed, &[]),
            ],
        );
        let target = |package: &str, kind: &str, name: &str, manifest: &str| model::CrateTarget {
            package: package.into(),
            kind: kind.into(),
            name: name.into(),
            manifest: manifest.into(),
        };
        d.out.meta.targets = [
            ("core", target("core", "lib", "core", "Cargo.toml")),
            ("test:e2e", target("core", "test", "e2e", "Cargo.toml")),
            (
                "bin:core_cli",
                target("core", "bin", "core-cli", "Cargo.toml"),
            ),
            (
                "bin:filter",
                target("filter", "bin", "filter", "examples/pipe/filter/Cargo.toml"),
            ),
        ]
        .into_iter()
        .map(|(k, t)| (k.to_string(), t))
        .collect();
        let gs = graphs(&d);
        // The largest graph's package first; then `core`'s targets, in the
        // order of their graphs (of one function each: reading order), those
        // of tests last.
        let homes: Vec<&str> = (0..gs.graphs.len()).map(|i| home(&gs.graphs[i])).collect();
        assert_eq!(
            homes,
            vec!["bin:filter", "bin:core_cli", "core", "test:e2e"]
        );
        // A package's first graph starts its box; `core`'s targets are
        // named, since it has graphs in several of them, the example
        // package's binary isn't: its box is titled by it.
        assert_eq!(heads(&d, &gs, 0, None), (true, false));
        assert_eq!(heads(&d, &gs, 1, Some(0)), (true, true));
        assert_eq!(heads(&d, &gs, 2, Some(1)), (false, true));
        assert!(box_title_html(&d, &gs, "bin:filter").contains("example"));
        // Where it is, unless its directory only repeats its name.
        assert!(box_title_html(&d, &gs, "bin:filter").contains("examples/pipe/filter"));
        d.out.meta.targets.get_mut("bin:filter").unwrap().manifest = "filter/Cargo.toml".into();
        assert!(!box_title_html(&d, &gs, "bin:filter").contains("cg-at"));
        assert!(box_title_html(&d, &gs, "core").contains("crate"));
        assert!(!box_title_html(&d, &gs, "core").contains("example"));
        assert_eq!(d.target_label("test:e2e"), "test e2e");
        assert_eq!(d.target_label("bin:core_cli"), "binary core-cli");
    }

    #[test]
    fn other_tests_are_listed_by_module() {
        use Status::*;
        let test = |id: &str, module: &str| {
            let mut t = f(id, Changed, &[]);
            t.1.info.test = true;
            t.1.info.module = module.into();
            t
        };
        let mut d = data(vec![
            test("c::a::tests::one", "c::a::tests"),
            test("c::b::tests::two", "c::b::tests"),
            test("c::a::tests::three", "c::a::tests"),
        ]);
        // Reading order would put `three` last.
        for (id, line) in [
            ("c::a::tests::one", 1),
            ("c::b::tests::two", 2),
            ("c::a::tests::three", 3),
        ] {
            d.out.items.get_mut(id).unwrap().info.line = line;
        }
        let gs = graphs(&d);
        assert_eq!(
            gs.tests,
            vec!["c::a::tests::one", "c::a::tests::three", "c::b::tests::two"]
        );
    }

    #[test]
    fn list_entries_name_the_module_that_the_heading_does_not() {
        let in_mod = |id: &str, m: &str| {
            let (id, mut it) = f(id, Status::Unchanged, &[]);
            it.info.module = m.into();
            (id, it)
        };
        let d = data(vec![
            in_mod("c::root_fn", "c"),
            in_mod("c::p::near_fn", "c::p"),
            in_mod("c::p::q::deeper_fn", "c::p::q"),
            in_mod("c::p::q::u::deep_fn", "c::p::q::u"),
            in_mod("other::x::far_fn", "other::x"),
        ]);
        // Without tags, as the page shows it.
        let text = |id: &str, home: Option<&str>, near: Option<&str>| {
            let html = elsewhere(&d, id, home, near);
            let mut out = String::new();
            let mut in_tag = false;
            for ch in html.chars() {
                match ch {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    _ if !in_tag => out.push(ch),
                    _ => {}
                }
            }
            out.trim().to_string()
        };
        // The module that the heading names is left out.
        assert_eq!(text("c::p::near_fn", None, Some("c::p")), "");
        // Another module of the crate, by its path within the crate.
        assert_eq!(text("c::p::q::deeper_fn", None, Some("c::p")), "in p::q");
        assert_eq!(text("c::p::near_fn", Some("c"), Some("c")), "in p");
        // Relative to the module in mind, where that takes fewer segments.
        assert_eq!(
            text("c::p::q::u::deep_fn", None, Some("c::p::q")),
            "in self::u"
        );
        assert_eq!(
            text("c::p::q::u::deep_fn", None, Some("c::p::q::t")),
            "in super::u"
        );
        assert_eq!(
            text("c::p::q::deeper_fn", None, Some("c::p::r::s")),
            "in p::q"
        );
        // More than two levels up: within the crate again.
        assert_eq!(
            text("c::p::q::u::deep_fn", None, Some("c::p::q::t::v::w")),
            "in p::q::u"
        );
        // The crate root, by the crate.
        assert_eq!(text("c::root_fn", None, Some("c::p")), "in c");
        // Another crate, with its crate.
        assert_eq!(
            text("other::x::far_fn", Some("c"), Some("c")),
            "in other::x"
        );
        assert_eq!(text("other::x::far_fn", None, Some("c")), "in other::x");
        // Outside a graph, only another crate is named.
        assert_eq!(text("c::p::near_fn", Some("c"), None), "");
        assert_eq!(text("other::x::far_fn", Some("c"), None), "in other::x");
    }

    #[test]
    fn relative_paths_go_up_with_super_and_down_with_self() {
        assert_eq!(relative_path("c::a::b", "c::a").as_deref(), Some("self::b"));
        assert_eq!(
            relative_path("c::a::b", "c::a::x").as_deref(),
            Some("super::b")
        );
        assert_eq!(
            relative_path("c::a::b", "c::a::x::y").as_deref(),
            Some("super::super::b")
        );
        assert_eq!(relative_path("c::a", "c::a::x").as_deref(), Some("super"));
        assert_eq!(relative_path("c::a::b", "c::a::x::y::z"), None);
        assert_eq!(relative_path("c::a", "d::a"), None);
    }

    #[test]
    fn crate_paths_are_tagged_with_their_kind_and_a_package_named_otherwise() {
        let mut d = data(Vec::new());
        let target = |package: &str, kind: &str, name: &str| model::CrateTarget {
            package: package.into(),
            kind: kind.into(),
            name: name.into(),
            manifest: format!("{package}/Cargo.toml"),
        };
        d.out.meta.targets = [
            ("py", target("node-api-python", "lib", "py")),
            ("bin:tool", target("tool", "bin", "tool")),
            ("lib_name", target("lib-name", "lib", "lib_name")),
            ("bin:cli", target("cli-pkg", "bin", "cli")),
            ("test:e2e", target("core", "test", "e2e")),
        ]
        .into_iter()
        .map(|(k, t)| (k.to_string(), t))
        .collect();
        let text = |m: &str| {
            let mut out = String::new();
            let mut in_tag = false;
            for ch in crate_path_html(&d, m).chars() {
                match ch {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    _ if !in_tag => out.push(ch),
                    _ => {}
                }
            }
            out
        };
        assert_eq!(text("py::sample"), "py::sample node-api-python");
        assert_eq!(text("py"), "py node-api-python");
        assert_eq!(text("bin:tool::cmd"), "tool::cmd bin");
        assert_eq!(text("bin:cli"), "cli bin · cli-pkg");
        assert_eq!(text("test:e2e::helpers"), "e2e::helpers test · core");
        assert_eq!(text("lib_name"), "lib_name");
        // Without the target, as a lone crate: by its id.
        assert_eq!(text("c::p"), "c::p");
    }
}
