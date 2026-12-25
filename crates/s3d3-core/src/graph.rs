use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde_json::json;

use crate::cache::rebuild_fts;
use crate::error::{Result, S3d3Error};
use crate::extract::normalize_rel_path;
use crate::model::{
    BootstrapProposal, BootstrapReport, CoverageReport, GodNode, GraphCommunity, GraphPathHop,
    GraphReport, ImportCycle, ShortestPathReport, SpecCrossingEdge, SurprisingConnection,
    UnspecdCommunity, UnspecdFile,
};
use crate::repo::now_epoch_secs;

#[derive(Debug, Clone)]
struct ResolvedEdgeRow {
    src_file: String,
    dst_file: String,
    dst_symbol: String,
    relation: String,
    confidence: String,
    confidence_score: f64,
}

fn load_code_files(cache_conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = cache_conn.prepare("SELECT path FROM files WHERE kind = 'code' ORDER BY path")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn load_edges(cache_conn: &Connection) -> Result<(Vec<ResolvedEdgeRow>, usize)> {
    let unresolved: i64 = cache_conn.query_row(
        "SELECT COUNT(*) FROM code_edges WHERE dst_file = ''",
        [],
        |r| r.get(0),
    )?;
    let mut stmt = cache_conn.prepare(
        "SELECT src_file, dst_file, dst_symbol, relation, confidence, confidence_score
         FROM code_edges
         WHERE dst_file != '' AND dst_file != src_file
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ResolvedEdgeRow {
            src_file: r.get(0)?,
            dst_file: r.get(1)?,
            dst_symbol: r.get(2)?,
            relation: r.get(3)?,
            confidence: r.get(4)?,
            confidence_score: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok((out, unresolved.max(0) as usize))
}

fn load_file_specs_map(
    spec_conn: &Connection,
    cache_conn: &Connection,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    // 1. code_bindings
    {
        let mut stmt = spec_conn.prepare("SELECT spec_id, target_path FROM code_bindings")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (sid, p) = r?;
            let norm = normalize_rel_path(&p);
            if !norm.is_empty() {
                map.entry(norm).or_default().insert(sid);
            }
        }
    }

    // 2. params bind_target
    {
        let mut stmt = spec_conn
            .prepare("SELECT spec_id, bind_target FROM params WHERE bind_target IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (sid, bt) = r?;
            if let Some((path, _)) = bt.split_once("::") {
                let norm = normalize_rel_path(path.trim());
                if !norm.is_empty() {
                    map.entry(norm).or_default().insert(sid);
                }
            }
        }
    }

    // 3. inline @spec anchors
    {
        let mut stmt = cache_conn.prepare("SELECT spec_id, file_path FROM code_anchors")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (sid, p) = r?;
            let norm = normalize_rel_path(&p);
            if !norm.is_empty() {
                map.entry(norm).or_default().insert(sid);
            }
        }
    }

    Ok(map)
}

fn load_top_symbols(cache_conn: &Connection, limit_per_file: usize) -> Result<BTreeMap<String, Vec<String>>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut stmt = cache_conn.prepare(
        "SELECT file_path, qualified_name, kind FROM symbols
         WHERE kind IN ('func', 'class', 'enum', 'const')
         ORDER BY file_path ASC, line_start ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for r in rows {
        let (fp, qname, _kind) = r?;
        let list = map.entry(fp).or_default();
        if list.len() < limit_per_file && !list.contains(&qname) {
            list.push(qname);
        }
    }
    Ok(map)
}

/// Deterministic modularity-based community detection on deduplicated undirected edges,
/// followed by connected-component refinement so every community is internally connected.
fn detect_communities(
    files: &[String],
    edges: &[ResolvedEdgeRow],
) -> Vec<usize> {
    let n = files.len();
    if n == 0 {
        return Vec::new();
    }
    let idx: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.as_str(), i))
        .collect();

    // Build deduplicated undirected weighted adjacency
    let mut pair_weights: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for e in edges {
        let (Some(&u), Some(&v)) = (idx.get(e.src_file.as_str()), idx.get(e.dst_file.as_str()))
        else {
            continue;
        };
        if u == v {
            continue;
        }
        let key = if u < v { (u, v) } else { (v, u) };
        let w = match e.relation.as_str() {
            "imports" | "extends" | "implements" => 1.5,
            _ => 1.0,
        } * e.confidence_score.clamp(0.25, 1.0);
        *pair_weights.entry(key).or_insert(0.0) += w;
    }

    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut degree = vec![0.0f64; n];
    let mut m = 0.0f64;
    for ((u, v), w) in pair_weights {
        adj[u].push((v, w));
        adj[v].push((u, w));
        degree[u] += w;
        degree[v] += w;
        m += w;
    }

    let mut comm: Vec<usize> = (0..n).collect();
    if m > 0.0 {
        let two_m = 2.0 * m;
        let mut comm_tot = degree.clone();

        for _pass in 0..16 {
            let mut moved = false;
            for i in 0..n {
                if adj[i].is_empty() {
                    continue;
                }
                let ci = comm[i];
                let ki = degree[i];

                let mut neigh_w: BTreeMap<usize, f64> = BTreeMap::new();
                for &(j, w) in &adj[i] {
                    *neigh_w.entry(comm[j]).or_insert(0.0) += w;
                }

                // Remove i from its current community
                comm_tot[ci] -= ki;
                let mut best_c = ci;
                let mut best_gain = 0.0f64;
                let k_in_ci = neigh_w.get(&ci).copied().unwrap_or(0.0);

                for (&cj, &k_in_cj) in &neigh_w {
                    if cj == ci {
                        continue;
                    }
                    let gain = (k_in_cj - k_in_ci) - ki * (comm_tot[cj] - comm_tot[ci]) / two_m;
                    if gain > best_gain + 1e-9 {
                        best_gain = gain;
                        best_c = cj;
                    }
                }

                comm[i] = best_c;
                comm_tot[best_c] += ki;
                if best_c != ci {
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
    }

    // Refine: split any community that isn't connected
    let mut visited = vec![false; n];
    let mut refined = vec![0usize; n];
    let mut next_cid = 0usize;
    for start in 0..n {
        if visited[start] {
            continue;
        }
        let target_c = comm[start];
        let mut q = VecDeque::new();
        q.push_back(start);
        visited[start] = true;
        while let Some(u) = q.pop_front() {
            refined[u] = next_cid;
            for &(v, _) in &adj[u] {
                if !visited[v] && comm[v] == target_c {
                    visited[v] = true;
                    q.push_back(v);
                }
            }
        }
        next_cid += 1;
    }

    refined
}

fn label_community(files: &[String]) -> String {
    if files.len() == 1 {
        return Path::new(&files[0])
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&files[0])
            .to_string();
    }
    let split_paths: Vec<Vec<&str>> = files.iter().map(|f| f.split('/').collect()).collect();
    let min_len = split_paths.iter().map(|p| p.len()).min().unwrap_or(0);
    let mut prefix = Vec::new();
    for i in 0..min_len.saturating_sub(1) {
        let seg = split_paths[0][i];
        if split_paths.iter().all(|p| p[i] == seg) {
            prefix.push(seg);
        } else {
            break;
        }
    }
    if !prefix.is_empty() {
        prefix.join("/")
    } else {
        Path::new(&files[0])
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("cluster")
            .to_string()
    }
}

/// Brandes directed betweenness centrality on the deduplicated directed file graph.
fn directed_betweenness(n: usize, adj: &[Vec<usize>]) -> Vec<f64> {
    let mut cb = vec![0.0f64; n];
    if n <= 2 {
        return cb;
    }
    for s in 0..n {
        let mut stack: Vec<usize> = Vec::with_capacity(n);
        let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut sigma = vec![0.0f64; n];
        sigma[s] = 1.0;
        let mut dist = vec![-1i64; n];
        dist[s] = 0;

        let mut q = VecDeque::new();
        q.push_back(s);
        while let Some(v) = q.pop_front() {
            stack.push(v);
            for &w in &adj[v] {
                if dist[w] < 0 {
                    q.push_back(w);
                    dist[w] = dist[v] + 1;
                }
                if dist[w] == dist[v] + 1 {
                    sigma[w] += sigma[v];
                    pred[w].push(v);
                }
            }
        }

        let mut delta = vec![0.0f64; n];
        while let Some(w) = stack.pop() {
            for &v in &pred[w] {
                if sigma[w] > 0.0 {
                    delta[v] += (sigma[v] / sigma[w]) * (1.0 + delta[w]);
                }
            }
            if w != s {
                cb[w] += delta[w];
            }
        }
    }
    let norm = ((n - 1) * (n - 2)) as f64;
    if norm > 0.0 {
        for x in &mut cb {
            *x /= norm;
        }
    }
    cb
}

/// Tarjan strongly connected components on directed import edges.
fn find_import_cycles(files: &[String], edges: &[ResolvedEdgeRow]) -> Vec<ImportCycle> {
    let n = files.len();
    let idx_map: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.as_str(), i))
        .collect();
    let mut adj_set: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    for e in edges {
        if e.relation != "imports" {
            continue;
        }
        if let (Some(&u), Some(&v)) = (
            idx_map.get(e.src_file.as_str()),
            idx_map.get(e.dst_file.as_str()),
        ) {
            if u != v {
                adj_set[u].insert(v);
            }
        }
    }
    let adj: Vec<Vec<usize>> = adj_set.into_iter().map(|s| s.into_iter().collect()).collect();

    struct Tarjan<'a> {
        adj: &'a [Vec<usize>],
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        sccs: Vec<Vec<usize>>,
    }
    impl<'a> Tarjan<'a> {
        fn strongconnect(&mut self, v: usize) {
            self.indices[v] = Some(self.index);
            self.lowlink[v] = self.index;
            self.index += 1;
            self.stack.push(v);
            self.on_stack[v] = true;

            for &w in &self.adj[v] {
                if self.indices[w].is_none() {
                    self.strongconnect(w);
                    self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
                } else if self.on_stack[w] {
                    self.lowlink[v] = self.lowlink[v].min(self.indices[w].unwrap());
                }
            }

            if self.lowlink[v] == self.indices[v].unwrap() {
                let mut comp = Vec::new();
                loop {
                    let w = self.stack.pop().unwrap();
                    self.on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                if comp.len() >= 2 {
                    self.sccs.push(comp);
                }
            }
        }
    }

    let mut t = Tarjan {
        adj: &adj,
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        sccs: Vec::new(),
    };
    for v in 0..n {
        if t.indices[v].is_none() {
            t.strongconnect(v);
        }
    }

    t.sccs
        .into_iter()
        .map(|comp| {
            let mut list: Vec<String> = comp.into_iter().map(|i| files[i].clone()).collect();
            list.sort();
            ImportCycle { files: list }
        })
        .collect()
}

/// Analyze the cached code dependency graph (communities, god nodes, surprising connections, import cycles).
pub fn analyze_graph(spec_conn: &Connection, cache_conn: &Connection) -> Result<GraphReport> {
    let files = load_code_files(cache_conn)?;
    let (edges, unresolved_count) = load_edges(cache_conn)?;
    let file_specs = load_file_specs_map(spec_conn, cache_conn)?;
    let n = files.len();

    let idx_map: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.as_str(), i))
        .collect();

    // Deduplicated directed simple edges
    let mut dir_set: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    let mut in_deg = vec![0usize; n];
    let mut out_deg = vec![0usize; n];
    for e in &edges {
        if let (Some(&u), Some(&v)) = (
            idx_map.get(e.src_file.as_str()),
            idx_map.get(e.dst_file.as_str()),
        ) {
            if u != v && dir_set[u].insert(v) {
                out_deg[u] += 1;
                in_deg[v] += 1;
            }
        }
    }
    let dir_adj: Vec<Vec<usize>> = dir_set.into_iter().map(|s| s.into_iter().collect()).collect();

    let comm_ids = detect_communities(&files, &edges);

    // Group files into communities
    let mut comm_members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, &c) in comm_ids.iter().enumerate() {
        comm_members.entry(c).or_default().push(i);
    }

    // Deduplicated undirected simple edges for bounded cohesion_score in [0.0, 1.0]
    let mut simple_undir: BTreeSet<(usize, usize)> = BTreeSet::new();
    for e in &edges {
        if let (Some(&u), Some(&v)) = (
            idx_map.get(e.src_file.as_str()),
            idx_map.get(e.dst_file.as_str()),
        ) {
            if u != v {
                simple_undir.insert(if u < v { (u, v) } else { (v, u) });
            }
        }
    }

    let mut communities = Vec::new();
    for (&cid, members) in &comm_members {
        let mfiles: Vec<String> = members.iter().map(|&i| files[i].clone()).collect();
        let mut internal = 0usize;
        let mut external = 0usize;
        for &(u, v) in &simple_undir {
            let cu = comm_ids[u];
            let cv = comm_ids[v];
            if cu == cid && cv == cid {
                internal += 1;
            } else if cu == cid || cv == cid {
                external += 1;
            }
        }
        let denom = internal + external;
        let cohesion_score = if denom == 0 {
            if mfiles.len() == 1 { 1.0 } else { 0.0 }
        } else {
            (internal as f64 / denom as f64).clamp(0.0, 1.0)
        };
        let mut bound_specs: BTreeSet<String> = BTreeSet::new();
        for f in &mfiles {
            if let Some(sids) = file_specs.get(f) {
                bound_specs.extend(sids.iter().cloned());
            }
        }
        communities.push(GraphCommunity {
            id: cid,
            label: label_community(&mfiles),
            files: mfiles,
            internal_edges: internal,
            external_edges: external,
            cohesion_score,
            bound_specs: bound_specs.into_iter().collect(),
        });
    }
    communities.sort_by(|a, b| b.files.len().cmp(&a.files.len()).then(a.id.cmp(&b.id)));

    // Directed god nodes (degree + Brandes betweenness)
    let betweenness = directed_betweenness(n, &dir_adj);
    let max_deg = (0..n).map(|i| in_deg[i] + out_deg[i]).max().unwrap_or(1).max(1) as f64;
    let max_bet = betweenness.iter().copied().fold(0.0f64, f64::max).max(1e-9);

    let mut god_nodes: Vec<GodNode> = (0..n)
        .filter(|&i| in_deg[i] + out_deg[i] > 0)
        .map(|i| {
            let deg_norm = (in_deg[i] + out_deg[i]) as f64 / max_deg;
            let bet_norm = betweenness[i] / max_bet;
            let score = 0.5 * deg_norm + 0.5 * bet_norm;
            let specs = file_specs
                .get(&files[i])
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            GodNode {
                file_path: files[i].clone(),
                in_degree: in_deg[i],
                out_degree: out_deg[i],
                betweenness: (betweenness[i] * 10000.0).round() / 10000.0,
                score: (score * 10000.0).round() / 10000.0,
                community_id: comm_ids[i],
                bound_specs: specs,
            }
        })
        .collect();
    god_nodes.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| (b.in_degree + b.out_degree).cmp(&(a.in_degree + a.out_degree)))
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    god_nodes.truncate(15);

    // Surprising connections (cross-community bridges, deduplicated by file pair)
    let mut seen_bridges: BTreeSet<(String, String)> = BTreeSet::new();
    let mut surprising_connections = Vec::new();
    for e in &edges {
        let (Some(&u), Some(&v)) = (
            idx_map.get(e.src_file.as_str()),
            idx_map.get(e.dst_file.as_str()),
        ) else {
            continue;
        };
        if comm_ids[u] == comm_ids[v] {
            continue;
        }
        if !seen_bridges.insert((e.src_file.clone(), e.dst_file.clone())) {
            continue;
        }
        let s_specs: BTreeSet<String> = file_specs.get(&e.src_file).cloned().unwrap_or_default();
        let d_specs: BTreeSet<String> = file_specs.get(&e.dst_file).cloned().unwrap_or_default();
        let crosses_spec_boundary = s_specs != d_specs;
        surprising_connections.push(SurprisingConnection {
            src_file: e.src_file.clone(),
            dst_file: e.dst_file.clone(),
            relation: e.relation.clone(),
            src_community: comm_ids[u],
            dst_community: comm_ids[v],
            crosses_spec_boundary,
            src_specs: s_specs.into_iter().collect(),
            dst_specs: d_specs.into_iter().collect(),
            confidence: e.confidence.clone(),
            confidence_score: e.confidence_score,
        });
    }
    surprising_connections.sort_by(|a, b| {
        b.crosses_spec_boundary
            .cmp(&a.crosses_spec_boundary)
            .then_with(|| a.src_file.cmp(&b.src_file))
            .then_with(|| a.dst_file.cmp(&b.dst_file))
    });
    surprising_connections.truncate(30);

    let import_cycles = find_import_cycles(&files, &edges);

    Ok(GraphReport {
        total_files: n,
        total_resolved_edges: edges.len(),
        total_unresolved_edges: unresolved_count,
        communities,
        god_nodes,
        surprising_connections,
        import_cycles,
    })
}

fn match_file_node(files: &[String], query: &str) -> Option<String> {
    let q = normalize_rel_path(query.trim());
    let file_part = q.split_once("::").map(|(f, _)| f).unwrap_or(&q);
    if files.iter().any(|f| f == file_part) {
        return Some(file_part.to_string());
    }
    files
        .iter()
        .find(|f| f.ends_with(file_part))
        .cloned()
        .or_else(|| {
            files.iter().find(|f| {
                Path::new(f)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(|st| st == file_part)
                    .unwrap_or(false)
            }).cloned()
        })
}

/// Find shortest path between two files or symbols in the cached code graph.
pub fn shortest_path(
    cache_conn: &Connection,
    from: &str,
    to: &str,
) -> Result<ShortestPathReport> {
    let files = load_code_files(cache_conn)?;
    let (edges, _) = load_edges(cache_conn)?;

    let resolve_endpoint = |q: &str| -> Option<String> {
        if let Some(f) = match_file_node(&files, q) {
            return Some(f);
        }
        // Fallback: lookup symbol name
        let sym = q.rsplit("::").next().unwrap_or(q).trim();
        cache_conn
            .query_row(
                "SELECT file_path FROM symbols WHERE name = ?1 OR qualified_name = ?1 LIMIT 1",
                [sym],
                |r| r.get::<_, String>(0),
            )
            .ok()
    };

    let (Some(src), Some(dst)) = (resolve_endpoint(from), resolve_endpoint(to)) else {
        return Ok(ShortestPathReport {
            from: from.to_string(),
            to: to.to_string(),
            found: false,
            directed: true,
            hops: Vec::new(),
        });
    };

    if src == dst {
        return Ok(ShortestPathReport {
            from: src,
            to: dst,
            found: true,
            directed: true,
            hops: Vec::new(),
        });
    }

    if let Some(hops) = bfs_path(&edges, &src, &dst, true) {
        return Ok(ShortestPathReport {
            from: src,
            to: dst,
            found: true,
            directed: true,
            hops,
        });
    }
    if let Some(hops) = bfs_path(&edges, &src, &dst, false) {
        return Ok(ShortestPathReport {
            from: src,
            to: dst,
            found: true,
            directed: false,
            hops,
        });
    }

    Ok(ShortestPathReport {
        from: src,
        to: dst,
        found: false,
        directed: true,
        hops: Vec::new(),
    })
}

fn bfs_path(
    edges: &[ResolvedEdgeRow],
    src: &str,
    dst: &str,
    directed: bool,
) -> Option<Vec<GraphPathHop>> {
    let mut adj: BTreeMap<&str, Vec<GraphPathHop>> = BTreeMap::new();
    for e in edges {
        adj.entry(e.src_file.as_str()).or_default().push(GraphPathHop {
            src_file: e.src_file.clone(),
            dst_file: e.dst_file.clone(),
            relation: e.relation.clone(),
            dst_symbol: e.dst_symbol.clone(),
            confidence: e.confidence.clone(),
        });
        if !directed {
            adj.entry(e.dst_file.as_str()).or_default().push(GraphPathHop {
                src_file: e.dst_file.clone(),
                dst_file: e.src_file.clone(),
                relation: format!("rev:{}", e.relation),
                dst_symbol: e.dst_symbol.clone(),
                confidence: e.confidence.clone(),
            });
        }
    }

    let mut q = VecDeque::new();
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut parent: BTreeMap<String, GraphPathHop> = BTreeMap::new();
    q.push_back(src);
    visited.insert(src);

    while let Some(u) = q.pop_front() {
        if u == dst {
            let mut hops = Vec::new();
            let mut cur = dst.to_string();
            while cur != src {
                let hop = parent.remove(&cur)?;
                cur = hop.src_file.clone();
                hops.push(hop);
            }
            hops.reverse();
            return Some(hops);
        }
        if let Some(list) = adj.get(u) {
            for h in list {
                if visited.insert(h.dst_file.as_str()) {
                    parent.insert(h.dst_file.clone(), h.clone());
                    q.push_back(h.dst_file.as_str());
                }
            }
        }
    }
    None
}

/// Detect code-ahead-of-spec drift (unspec'd files, unspec'd communities, spec-crossing edges).
pub fn analyze_coverage(spec_conn: &Connection, cache_conn: &Connection) -> Result<CoverageReport> {
    let files = load_code_files(cache_conn)?;
    let (edges, _) = load_edges(cache_conn)?;
    let file_specs = load_file_specs_map(spec_conn, cache_conn)?;
    let top_syms = load_top_symbols(cache_conn, 6)?;
    let graph = analyze_graph(spec_conn, cache_conn)?;

    let mut file_comm: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for c in &graph.communities {
        for f in &c.files {
            file_comm.insert(f.clone(), (c.id, c.label.clone()));
        }
    }

    let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
    let mut out_deg: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen_dir: BTreeSet<(String, String)> = BTreeSet::new();
    for e in &edges {
        if seen_dir.insert((e.src_file.clone(), e.dst_file.clone())) {
            *out_deg.entry(e.src_file.clone()).or_insert(0) += 1;
            *in_deg.entry(e.dst_file.clone()).or_insert(0) += 1;
        }
    }

    let mut unspecd_files = Vec::new();
    let mut bound_count = 0usize;

    for f in &files {
        let is_bound = file_specs.get(f).map(|s| !s.is_empty()).unwrap_or(false);
        if is_bound {
            bound_count += 1;
            continue;
        }
        let mut coupled: BTreeSet<String> = BTreeSet::new();
        for e in &edges {
            if e.src_file == *f {
                if let Some(sids) = file_specs.get(&e.dst_file) {
                    coupled.extend(sids.iter().cloned());
                }
            } else if e.dst_file == *f {
                if let Some(sids) = file_specs.get(&e.src_file) {
                    coupled.extend(sids.iter().cloned());
                }
            }
        }
        let (cid, clabel) = file_comm
            .get(f)
            .cloned()
            .unwrap_or((0, "unclustered".to_string()));
        unspecd_files.push(UnspecdFile {
            file_path: f.clone(),
            community_id: cid,
            community_label: clabel,
            in_degree: in_deg.get(f).copied().unwrap_or(0),
            out_degree: out_deg.get(f).copied().unwrap_or(0),
            top_symbols: top_syms.get(f).cloned().unwrap_or_default(),
            coupled_specs: coupled.into_iter().collect(),
        });
    }

    let mut unspecd_communities = Vec::new();
    for c in &graph.communities {
        let b = c
            .files
            .iter()
            .filter(|f| file_specs.get(*f).map(|s| !s.is_empty()).unwrap_or(false))
            .count();
        let pct = if c.files.is_empty() {
            100.0
        } else {
            (b as f64 / c.files.len() as f64) * 100.0
        };
        if pct < 50.0 {
            unspecd_communities.push(UnspecdCommunity {
                community_id: c.id,
                label: c.label.clone(),
                total_files: c.files.len(),
                bound_files: b,
                coverage_pct: (pct * 10.0).round() / 10.0,
                files: c.files.clone(),
            });
        }
    }

    // Spec-crossing edges: one endpoint is bound, the other is unspec'd
    let mut seen_cross: BTreeSet<(String, String)> = BTreeSet::new();
    let mut spec_crossing_edges = Vec::new();
    for e in &edges {
        let s_specs = file_specs.get(&e.src_file).filter(|s| !s.is_empty());
        let d_specs = file_specs.get(&e.dst_file).filter(|s| !s.is_empty());
        let (specd_file, unspecd_file, specs) = match (s_specs, d_specs) {
            (Some(ss), None) => (&e.src_file, &e.dst_file, ss),
            (None, Some(ds)) => (&e.dst_file, &e.src_file, ds),
            _ => continue,
        };
        if !seen_cross.insert((e.src_file.clone(), e.dst_file.clone())) {
            continue;
        }
        spec_crossing_edges.push(SpecCrossingEdge {
            src_file: e.src_file.clone(),
            dst_file: e.dst_file.clone(),
            relation: e.relation.clone(),
            specd_file: specd_file.clone(),
            unspecd_file: unspecd_file.clone(),
            spec_ids: specs.iter().cloned().collect(),
        });
    }

    let total = files.len();
    let pct = if total == 0 {
        100.0
    } else {
        (bound_count as f64 / total as f64) * 100.0
    };

    Ok(CoverageReport {
        total_code_files: total,
        bound_files: bound_count,
        unspecd_file_count: unspecd_files.len(),
        file_coverage_pct: (pct * 10.0).round() / 10.0,
        unspecd_files,
        unspecd_communities,
        spec_crossing_edges,
    })
}

/// Synthesize draft spec proposals from unspec'd files (if `diff_only`) or all code files.
/// When `apply == true`, inserts proposals as `INFERRED` pending notes into `s3d3.db`.
pub fn bootstrap_specs(
    spec_conn: &Connection,
    cache_conn: &Connection,
    diff_only: bool,
    apply: bool,
) -> Result<BootstrapReport> {
    let coverage = analyze_coverage(spec_conn, cache_conn)?;
    let graph = analyze_graph(spec_conn, cache_conn)?;
    let top_syms = load_top_symbols(cache_conn, 8)?;
    let file_specs = load_file_specs_map(spec_conn, cache_conn)?;
    let (edges, _) = load_edges(cache_conn)?;

    let mut existing_ids: BTreeSet<String> = BTreeSet::new();
    {
        let mut stmt = spec_conn.prepare("SELECT id FROM specs")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            existing_ids.insert(r?);
        }
    }

    let target_files: Vec<String> = if diff_only {
        coverage
            .unspecd_files
            .iter()
            .map(|u| u.file_path.clone())
            .collect()
    } else {
        load_code_files(cache_conn)?
    };

    let mut file_comm: BTreeMap<String, usize> = BTreeMap::new();
    for c in &graph.communities {
        for f in &c.files {
            file_comm.insert(f.clone(), c.id);
        }
    }

    // Group target files by module directory (or single file stem for standalone new files in diff mode)
    let mut groups: BTreeMap<(usize, String), Vec<String>> = BTreeMap::new();
    for f in target_files {
        let cid = file_comm.get(&f).copied().unwrap_or(0);
        let dir_key = if diff_only {
            Path::new(&f)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&f)
                .to_string()
        } else {
            Path::new(&f)
                .parent()
                .map(|p| normalize_rel_path(&p.to_string_lossy()))
                .unwrap_or_else(|| "root".to_string())
        };
        groups.entry((cid, dir_key)).or_default().push(f);
    }

    let mut used_ids = existing_ids.clone();
    let mut proposals = Vec::new();
    for ((cid, group_key), mut gfiles) in groups {
        gfiles.sort();
        let slug = sanitize_spec_slug(&group_key);
        let mut proposed_id = format!("AUTO-{slug}");
        let mut n = 2usize;
        while !used_ids.insert(proposed_id.clone()) {
            proposed_id = format!("AUTO-{slug}-{n}");
            n += 1;
        }

        let mut candidate_bindings = Vec::new();
        for f in &gfiles {
            if let Some(syms) = top_syms.get(f) {
                for s in syms.iter().take(4) {
                    if candidate_bindings.len() < 8 {
                        candidate_bindings.push(format!("{f}::{s}"));
                    }
                }
            } else if candidate_bindings.len() < 8 {
                candidate_bindings.push(f.clone());
            }
        }

        let mut coupled_specs: BTreeSet<String> = BTreeSet::new();
        let gset: BTreeSet<&str> = gfiles.iter().map(String::as_str).collect();
        for e in &edges {
            if gset.contains(e.src_file.as_str()) {
                if let Some(sids) = file_specs.get(&e.dst_file) {
                    coupled_specs.extend(sids.iter().cloned());
                }
            } else if gset.contains(e.dst_file.as_str()) {
                if let Some(sids) = file_specs.get(&e.src_file) {
                    coupled_specs.extend(sids.iter().cloned());
                }
            }
        }
        let coupled_vec: Vec<String> = coupled_specs.into_iter().collect();
        let refs = if coupled_vec.is_empty() {
            String::new()
        } else {
            format!(
                " Coupled with {}.",
                coupled_vec
                    .iter()
                    .map(|s| format!("[[{s}]]"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let title = format!("Draft spec for {group_key}");
        let summary = format!(
            "[INFERRED bootstrap proposal] Covers {} file(s): {}.{}",
            gfiles.len(),
            gfiles.join(", "),
            refs
        );
        let confidence_score = if coupled_vec.is_empty() { 0.65 } else { 0.8 };

        proposals.push(BootstrapProposal {
            proposed_spec_id: proposed_id,
            title,
            summary,
            community_id: cid,
            files: gfiles,
            candidate_bindings,
            coupled_specs: coupled_vec,
            confidence: "INFERRED".to_string(),
            confidence_score,
        });
    }

    let mut queued_op_ids = Vec::new();
    if apply && !proposals.is_empty() {
        let now = now_epoch_secs();
        for p in &proposals {
            let payload = json!({
                "source": "bootstrap",
                "diff_only": diff_only,
                "proposed_spec_id": p.proposed_spec_id,
                "title": p.title,
                "files": p.files,
                "candidate_bindings": p.candidate_bindings,
                "coupled_specs": p.coupled_specs,
                "confidence": p.confidence,
                "confidence_score": p.confidence_score,
            });
            let raw_text = format!(
                "{} | Bindings: {}",
                p.summary,
                p.candidate_bindings.join(", ")
            );
            spec_conn.execute(
                "INSERT INTO pending_ops
                    (op_type, target_spec_id, target_req_key, payload_json, raw_text, author, status, created_at)
                 VALUES ('note', NULL, NULL, ?1, ?2, 'agent', 'pending', ?3)",
                params![payload.to_string(), raw_text, now],
            )?;
            queued_op_ids.push(spec_conn.last_insert_rowid());
        }
        rebuild_fts(spec_conn, cache_conn)?;
    }

    Ok(BootstrapReport {
        diff_only,
        applied: apply,
        proposals,
        queued_op_ids,
    })
}

fn sanitize_spec_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "MODULE".to_string()
    } else {
        trimmed.chars().take(28).collect()
    }
}

/// Idempotently install an async non-blocking git `post-commit` hook that runs `s3d3 sync`.
pub fn install_git_hook(root: &Path) -> Result<PathBuf> {
    let git_dir = root.join(".git");
    if !git_dir.is_dir() {
        return Err(S3d3Error::NotFound(format!(
            "git directory not found at {}",
            git_dir.display()
        )));
    }
    let hooks_dir = git_dir.join("hooks");
    fs::create_dir_all(&hooks_dir)?;
    let hook_path = hooks_dir.join("post-commit");

    let marker_start = "# s3d3-hook-start";
    let marker_end = "# s3d3-hook-end";
    let snippet = format!(
        "{marker_start}\nif command -v s3d3 >/dev/null 2>&1; then\n  (s3d3 sync >/dev/null 2>&1 &)\nfi\n{marker_end}\n"
    );

    let existing = fs::read_to_string(&hook_path).unwrap_or_default();
    let updated = if existing.trim().is_empty() {
        format!("#!/bin/sh\n{snippet}")
    } else if let (Some(s), Some(e)) = (existing.find(marker_start), existing.find(marker_end)) {
        let after = existing[e + marker_end.len()..].trim_start_matches('\n');
        format!("{}{snippet}{after}", &existing[..s])
    } else {
        let mut next = existing;
        if !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&snippet);
        next
    };

    fs::write(&hook_path, updated)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&hook_path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&hook_path, perms)?;
    }

    Ok(hook_path)
}
