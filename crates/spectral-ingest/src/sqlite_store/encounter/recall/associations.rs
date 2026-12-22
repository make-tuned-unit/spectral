//! Rank neighbors from eligible co-retrieval and shared-session evidence.
//!
//! The owner-facing index may contain IDs that have no retrievable row.
//! Neither an absent nor an ineligible endpoint may contribute to a degree,
//! the global pair count, an anchor's top list, or the normalization factor.
use super::{RecallProjection, RecallReader};
use crate::{sqlite_store::parse_store_time, RelatedMemory};
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashMap;

type Counts = HashMap<String, u64>;

fn add(map: &mut Counts, key: &str, n: u64) -> Result<()> {
    if let Some(current) = map.get_mut(key) {
        *current = current
            .checked_add(n)
            .ok_or_else(|| anyhow::anyhow!("co-retrieval count overflow"))?;
    } else {
        map.insert(key.to_owned(), n);
    }
    Ok(())
}

// Degrees are needed only for lift. Raw affinities can use the seed indexes
// without visiting unrelated sessions or tallying every memory's popularity.
#[derive(Default)]
struct Population {
    incident: Counts,
    pairs: u128,
}

struct Neighbors<'a> {
    seeds: &'a [&'a str],
    rows: Vec<Counts>,
    population: Option<Population>,
}

impl<'a> Neighbors<'a> {
    fn new(seeds: &'a [&'a str], lift: bool) -> Self {
        Self {
            seeds,
            rows: vec![Counts::new(); seeds.len()],
            population: lift.then(Population::default),
        }
    }

    fn observe_pair(&mut self, a: &str, b: &str, n: u64) -> Result<()> {
        if a == b || n == 0 {
            return Ok(());
        }
        if let Some(p) = &mut self.population {
            p.pairs += u128::from(n);
            add(&mut p.incident, a, n)?;
            add(&mut p.incident, b, n)?;
        }
        for (&seed, row) in self.seeds.iter().zip(&mut self.rows) {
            if seed == a {
                add(row, b, n)?;
            }
            if seed == b {
                add(row, a, n)?;
            }
        }
        Ok(())
    }

    fn observe_session(&mut self, ids: &[String]) -> Result<()> {
        if ids.len() < 2 {
            return Ok(());
        }
        // Every member meets n-1 others once. The memory_sessions primary
        // key guarantees distinct membership. Never expand the clique.
        if let Some(p) = &mut self.population {
            let n = ids.len() as u64;
            p.pairs += u128::from(n) * u128::from(n - 1) / 2;
            for id in ids {
                add(&mut p.incident, id, n - 1)?;
            }
        }
        for (&seed, row) in self.seeds.iter().zip(&mut self.rows) {
            if ids.iter().any(|id| id == seed) {
                for id in ids.iter().filter(|id| *id != seed) {
                    add(row, id, 1)?;
                }
            }
        }
        Ok(())
    }

    fn finish(self, limit: usize, min_count: u64) -> Vec<Vec<RelatedMemory>> {
        self.seeds
            .iter()
            .zip(self.rows)
            .map(|(&seed, row)| {
                let mut results: Vec<_> = row
                    .into_iter()
                    .filter(|(_, n)| *n >= min_count)
                    .map(|(id, n)| {
                        let lift = self.population.as_ref().map_or(0.0, |p| {
                            (n as f64 * p.pairs as f64)
                                / (p.incident[seed] as f64 * p.incident[&id] as f64)
                        });
                        RelatedMemory {
                            memory_id: id,
                            co_count: n,
                            lift,
                            memory: None,
                        }
                    })
                    .collect();
                let order = |a: &RelatedMemory, b: &RelatedMemory| {
                    b.lift
                        .total_cmp(&a.lift)
                        .then_with(|| b.co_count.cmp(&a.co_count))
                        .then_with(|| a.memory_id.cmp(&b.memory_id))
                };
                if results.len() > limit {
                    results.select_nth_unstable_by(limit, order);
                    results.truncate(limit);
                }
                results.sort_unstable_by(order);
                results
            })
            .collect()
    }
}

impl RecallReader<'_> {
    /// A raw affinity list per supplied anchor, in input order. Apply all
    /// exclusions before truncating. A missing anchor gets an empty list.
    pub fn related(&self, seeds: &[&str], limit: usize) -> Result<Vec<Vec<RelatedMemory>>> {
        self.measure(seeds, limit, 1, false)
    }

    /// As [Self::related], with a minimum support count and lift measured in
    /// the same population. One pass serves all anchors. A timed view accepts
    /// indexed pair counts only once the aggregate itself has been published.
    pub fn recommendations(
        &self,
        seeds: &[&str],
        limit: usize,
        min_count: u64,
    ) -> Result<Vec<Vec<RelatedMemory>>> {
        self.measure(seeds, limit, min_count, true)
    }

    fn measure(
        &self,
        seeds: &[&str],
        limit: usize,
        min_count: u64,
        lift: bool,
    ) -> Result<Vec<Vec<RelatedMemory>>> {
        if seeds.is_empty() || limit == 0 {
            return Ok((0..seeds.len()).map(|_| vec![]).collect());
        }
        self.read(|conn, view| {
            let mut results = Neighbors::new(seeds, lift);
            self.evidence(conn, view, &mut results)?;
            Ok(results.finish(limit, min_count))
        })
    }

    fn evidence(
        &self,
        conn: &Connection,
        view: &RecallProjection,
        out: &mut Neighbors<'_>,
    ) -> Result<()> {
        let before = |stamp: &str| {
            self.at
                .is_none_or(|at| parse_store_time(stamp).is_some_and(|t| t < at))
        };
        let raw = out.population.is_none();
        let seeds = raw.then(|| serde_json::to_string(out.seeds)).transpose()?;
        let where_pairs = if raw {
            "WHERE p.memory_id_a IN (SELECT value FROM json_each(?1))
             OR p.memory_id_b IN (SELECT value FROM json_each(?1))"
        } else {
            ""
        };
        {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT p.memory_id_a,p.memory_id_b,p.co_count,p.last_updated
                 FROM co_retrieval_pairs p
                 JOIN memories a ON a.id=p.memory_id_a JOIN memories b ON b.id=p.memory_id_b
                 {where_pairs}"
            ))?;
            let mut rows = stmt.query(rusqlite::params_from_iter(seeds.iter()))?;
            while let Some(row) = rows.next()? {
                let a = row.get_ref(0)?.as_str()?;
                let b = row.get_ref(1)?.as_str()?;
                if !view.excluded.contains(a)
                    && !view.excluded.contains(b)
                    && before(row.get_ref(3)?.as_str()?)
                {
                    out.observe_pair(a, b, row.get(2)?)?;
                }
            }
        }
        if !self.store.session_pairs_derived
            || !conn
                .prepare_cached("SELECT sessions FROM co_retrieval_state")?
                .query_row([], |r| r.get::<_, bool>(0))?
        {
            return Ok(());
        }
        let where_sessions = if raw {
            "WHERE s.session_id IN (SELECT session_id FROM memory_sessions
               WHERE memory_id IN (SELECT value FROM json_each(?1)))"
        } else {
            ""
        };
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT s.session_id,s.memory_id,s.created_at
             FROM memory_sessions s JOIN memories m ON m.id=s.memory_id
             {where_sessions} ORDER BY s.session_id,s.memory_id"
        ))?;
        let mut rows = stmt.query(rusqlite::params_from_iter(seeds.iter()))?;
        let mut members = Vec::new();
        let mut current = String::new();
        while let Some(row) = rows.next()? {
            let id = row.get_ref(1)?.as_str()?;
            if view.excluded.contains(id) || !before(row.get_ref(2)?.as_str()?) {
                continue;
            }
            let session = row.get_ref(0)?.as_str()?;
            if current != session {
                out.observe_session(&members)?;
                members.clear();
                current.clear();
                current.push_str(session);
            }
            members.push(id.to_owned());
        }
        out.observe_session(&members)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite_store::SqliteStore;
    use rusqlite::params;
    use spectral_core::visibility::Visibility::Public;

    #[test]
    fn multi_anchor_statistics_match_an_explicit_pair_matrix() -> Result<()> {
        const N: usize = 31;
        let db = SqliteStore::open_in_memory()?;
        let at = "2024-02-03T04:05:06Z";
        let past = "2024-02-03T04:05:05Z";
        let live = |i: usize| !i.is_multiple_of(4) && i % 7 != 1;
        let mut counts = [[0u64; N]; N];
        let names: Vec<_> = (0..N).map(|i| format!("m{i:02}")).collect();
        let seeds: Vec<_> = names.iter().map(String::as_str).collect();
        let reader = db.recall_reader(Public, at.parse()?, Some("this"));
        for shared in [false, true] {
            if !shared {
                let conn = db.conn();
                for (i, name) in names.iter().enumerate() {
                    conn.execute(
                        "INSERT INTO memories(id,key,content,visibility,created_at,episode_id)
                         VALUES(?1,?1,'evidence',?2,?3,?4)",
                        params![
                            name,
                            if i % 4 == 0 { "team" } else { "public" },
                            past,
                            if i % 7 == 1 { "this" } else { "other" }
                        ],
                    )?;
                    for j in 0..i {
                        let n = ((i * 137 + j * 101) % 9) as u64;
                        let time = if (i + j) % 5 == 0 { at } else { past };
                        conn.execute(
                            "INSERT INTO co_retrieval_pairs VALUES(?1,?2,?3,?4)",
                            params![names[j], name, n, time],
                        )?;
                        if live(i) && live(j) && time == past {
                            counts[i][j] += n;
                            counts[j][i] += n;
                        }
                    }
                }
                conn.execute(
                    "INSERT INTO co_retrieval_pairs VALUES('absent','m03',900,?1)",
                    [past],
                )?;
            } else {
                let conn = db.conn();
                for s in 0..8 {
                    let mut members = Vec::<usize>::new();
                    for (i, name) in names.iter().enumerate() {
                        if (i * 13 + s * 7) % 11 < 4 {
                            continue;
                        }
                        let time = if (i + s) % 3 == 0 { at } else { past };
                        conn.execute(
                            "INSERT INTO memory_sessions VALUES(?1,?2,?3)",
                            params![name, s, time],
                        )?;
                        if live(i) && time == past {
                            for &j in &members {
                                counts[i][j] += 1;
                                counts[j][i] += 1;
                            }
                            members.push(i);
                        }
                    }
                }
            }
            let degree = counts.map(|row| row.iter().sum::<u64>());
            let total = degree.iter().sum::<u64>() / 2;
            for k in [0, 3, N] {
                for lift in [false, true] {
                    let min = if lift { 2 } else { 1 };
                    let groups = if lift {
                        reader.recommendations(&seeds, k, min)?
                    } else {
                        reader.related(&seeds, k)?
                    };
                    assert_eq!(groups.len(), N);
                    for (i, group) in groups.iter().enumerate() {
                        let mut expected: Vec<_> = (0..N)
                            .filter(|&j| counts[i][j] >= min)
                            .map(|j| {
                                let n = counts[i][j];
                                let value = if lift {
                                    (total * n) as f64 / (degree[i] * degree[j]) as f64
                                } else {
                                    0.0
                                };
                                (seeds[j], n, value)
                            })
                            .collect();
                        expected.sort_by(|a, b| {
                            b.2.total_cmp(&a.2).then(b.1.cmp(&a.1)).then(a.0.cmp(b.0))
                        });
                        expected.truncate(k);
                        let got: Vec<_> = group
                            .iter()
                            .map(|r| (r.memory_id.as_str(), r.co_count, r.lift))
                            .collect();
                        assert_eq!(got, expected, "{i} k={k} lift={lift} sessions={shared}");
                    }
                }
            }
        }
        Ok(())
    }
}
