# Spectral Harmony v7 retrieval benchmarks and architecture

This report measures retrieval. The separate [end-to-end QA evaluation](HARMONY_QA.md)
uses a reader and judge and measures how often the resulting answer is correct.

> **Zero LLM. Zero embedding model. Zero external network.**
> Sub-millisecond to low-millisecond across **eight standard benchmarks** — including **`5.27 ms/q` on 474-session (~1.5M-token) LongMemEval-M haystacks**, **`1.10 ms/q` on 1-million-token BEAM 1M chats**, and **`2.82 ms` p50 at 57,000 memories**.
> All frozen Spectral policies (`V1`, `V2Shaped`, `ConversationsV1`, `ConversationsV2`) remain **100% bit-identical** across 3,233 frozen queries, `c3_default_features_are_inference_free` holds, and all **D1–D5 cryptographic & physical deletion guarantees** pass 12/12.

---

## 1. Unified Zero-Model Architecture (Harmony v7)

Spectral Harmony (`TurnPolicyVersion::HarmonyV1`, `Brain::harmony_search`, `TurnPlan::with_harmony`) fuses Lexical/Dialogue retrieval with all three re-architected first-generation cognitive layers, a deterministic zero-neural morphological/concept lattice, and zero-model multi-facet / episode-synergy orchestration:

1. **Cognitive Spectrography v5 (`spectral_core::cognitive`, re-exported via `spectral_spectrogram`)**
   - Precomputed **10-dimensional** `CognitiveProfile` stored directly on every `ConversationIndex::Slot` (zero per-query text fetches): `entity_density`, `decision_polarity`, `causal_depth`, `emotional_valence`, `temporal_specificity`, `change_signal`, `preference_signal` (standing user instructions & explicit preferences), **`quantity_signal`** (counts, durations, clock times, amounts, and concrete completed/owned user activities), `assertiveness`, and `is_question`.
   - Asymmetric `QuerySpectralTarget` mapping epistemic, preference, and quantitative query cues (`temporal`, `causal`, `decision`, `plan/task`, `change`, `emotional`, `advice`, `discovery`, `want_preference`, **`want_quantity`** on `"how many"`, `"how much"`, `"how long"`, `"total"`, `"average"`, `"what time"`, `"order of"`, plus `wants_enumeration`) to declarative answer shapes.
   - **Clock-Scoped Relative Temporal-Window Grounding (`ConversationIndex::relative_time_window_scores`):** resolves explicit relative query windows (`"in the past two weeks"`, `"two weeks ago"`, `"a month ago"`, `"last week"`, `"recently"`) strictly against `context.now` and O(1) cached corpus observation bounds (`obs_days`), boosting topically grounded turns inside the requested window (`"relative_time"`).
   - **Role- & Budget-Safe Cognitive Q→A Resonance Transfer:** detects true bare non-factual questions (`<= 15` words, zero first-person factual self-disclosure), damps them conservatively (`0.68×` with a verified concise reply `<= 900` bytes, `0.88×` at boundaries), and transfers `+0.34×` lexical mass forward to immediate declarative replies (`pos + 1` / `pos + 2`) — never inverting a target-speaker `User:` prompt onto an off-speaker `Assistant:` essay.
   - **Bi-Temporal Belief Updates & Calendar Alignment:** boosts newest cross-session state-transition turns on `"currently"`/`"changed"` queries (`"belief_update"`), explicitly mentioned calendar periods (`"mentioned_date"`), and conservatively grounded observation dates (`"observed_date"` via O(1) `obs_days`).
   - Symmetric cross-domain observation analogy via `Brain::structural_analogies` / `TurnPlan::with_structural_analogies`, plus deterministic provenance-bound `Brain::consolidate_episode`.
2. **Temporal-Landmark Constellation Fingerprinting v4 (`ConversationIndex::constellation_probe` + SQLite `constellation_fingerprints`)**
   - Shazam-style rare content-landmark pairs split across turns within an episode (`gap 1..=12`, excluding cached speaker names and pairs already co-occurring on a single turn), with irregular-morphology landmark fallback (`bought ↔ buy`, `children ↔ kids`), unified speaker-polarity alignment (`slot_speaker_alignment`), sublinear multi-pair accumulation, and turn-length normalization.
   - Durable persistence via `Brain::persist_landmark_constellations` into `constellation_fingerprints` (inheriting `ON DELETE CASCADE` under D1–D5, with O(log N) PRIMARY KEY range-seek fast-exit when empty).
3. **Cognitive-Guided Brain-Local Distributional ACR v4 (`ConversationIndex::acr_bridge_probe` + 2-hop Knowledge Graph)**
   - Cognitive- and speaker-polarity-guided seed selection (`0.55×` bare questions, `0.45×` off-speaker essays), ultra-rare entity unigram AND adjacent content-bigram cross-session bridging (`O(|a|+|b|)` sorted-slot intersection), brain-local episodic PMI co-occurrence (`AcrBridgeKind::DistributionalPmi` learned strictly from visible brain history with zero external weights), two-turn bridge-to-reply dialogue handoffs, and 2-hop visible knowledge-graph provenance bridging when an ontology is present.
4. **Zero-Model Morphological & Directional Concept Lattice (`spectral_core::lexicon`, `ConversationIndex::concept_bridge_probe`)**
   - Bidirectional irregular English morphology (`went ↔ go`, `bought ↔ buy`, `children ↔ kids`, `competition ↔ contest`) plus strictly directional general-concept → concrete-instance frames (pets, careers, food/cooking/baking/citrus, food delivery, photography/optics, electronics/power, research/publications, citations/privacy, footwear/wardrobe, museums/charity, hobbies, travel, health, music, finance, etc.), pre-stemmed once per process via SQLite FTS5 Porter, speaker-polarity gated, IDF-weighted, declarative-only, and auditable in `HarmonyMatch::concept_witness`.
5. **Two-Pass Calibrated Fusion, Top-Anchor Episode Synergy & Zero-Model Submodular Multi-Facet Coverage**
   - Two-pass score-floor calibration (`rescue_scale`, clamped `1.0..=1.22`), sublinear multi-layer combination (`best + 0.65 * rest`) with Cross-Session Harmonic Triangle Lock (`1.18×` / `1.26×`), and **Top-Anchor Episode-Level Harmonic Synergy** (computed strictly from high-confidence declarative turns `>= 0.40×` anchor and applied only to the first selected anchor of an episode `ep_count == 0`, lifting multi-turn relevant sessions without stuffing turns #2..#10 into tight byte budgets).
   - **Zero-Model Submodular Multi-Facet Coverage (`ConversationIndex::query_facet_coverage`):** tracks per-candidate bitmasks of high-IDF query facets (including bridged Concept terms); after Rank #1 is locked, gently lifts competitive (`>= 0.55×` anchor) declarative target-speaker turns covering still-uncovered rare query facets (`<= +11%`), solving IDF monopoly on multi-entity and two-event queries.
   - Budget-aware episode diversity, single-turn wall-of-text guard (`> 50%` of budget), and closed-loop Outcome Ledger trust (`Used` lift + `Wrong` active demotion & veto).

---

## 2. Longer histories on LongMemEval-M (frozen Harmony v7.2)

### A. LongMemEval-M retrieval sample

The retrieval run sampled every fifth **answerable** row in the cleaned M file.
Its 94 questions cover 44,576 sessions and 459,404 turns, including 183 labeled
sessions and 187 evidence turns. These longer histories reuse questions from S.
The QA sample selects every fifth row **before** filtering for answerability.
Only 24 question IDs overlap between these two M samples.

#### Standard LongMemEval-M Session Retrieval (from top-40 ranked turns, ~474 sessions per question)

| Mode | Session R@5 *(All-Gold)* | Session R@10 *(All-Gold)* | Session R@40t *(All-Gold)* | Session MRR | Latency |
|---|---:|---:|---:|---:|---:|
| `ConversationsV2` (`lexical`) | `79.78%` (`75.53%`) | `89.07%` (`84.04%`) | `92.90%` (`89.36%`) | `0.8523` | `1.39 ms/q` |
| `Spectrography v5` (alone) | `80.87%` (`77.66%`, `2/0`) | `89.62%` (`85.11%`) | `93.44%` (`90.43%`) | `0.8447` | `1.35 ms/q` |
| `Constellation v4` (alone) | `79.78%` (`75.53%`) | `89.62%` (`85.11%`, `1/0`) | `92.90%` (`89.36%`) | `0.8414` | `2.03 ms/q` |
| `ACR v4` (alone) | **`81.42%`** (`77.66%`, `3/0`) | `89.07%` (`84.04%`) | `92.90%` (`89.36%`) | `0.8550` | `2.62 ms/q` |
| `Concept Bridge` (alone) | `80.33%` (`75.53%`) | `89.07%` (`84.04%`) | `93.44%` (`90.43%`) | `0.8550` | `1.71 ms/q` |
| **Spectral Harmony v7 (`full`)** | **`80.87%`** (`76.60%`) | **`90.71%`** (**`87.23%`**, `+3.19pp`) | **`93.44%`** (**`90.43%`**) | **`0.8527`** | **`5.27 ms/q`** |

- **LongMemEval-M Session Recall by Category (`lexical → v7 full`):** `single-session-user 100.00%`, `single-session-assistant 100.00%`, `knowledge-update 100.00%`, **`multi-session` R@5 `68.85% → 73.77% (+4.92 pp)` / R@10 `80.33% → 81.97% (+1.64 pp)`**, **`single-session-preference` R@5 `50.00% → 66.67% (+16.67 pp)` / R@10 `83.33%`**, **`temporal-reasoning` R@10 `88.71% → 91.94% (+3.23 pp)`**.

#### Exact turn recall on LongMemEval-M (187 labeled turns)

| Budget | `ConversationsV2` | **Harmony v7 (`full`)** | Δ Turns (95% CI, McNemar $p$) | Turn MRR (`lex → full`) |
|---|---:|---:|---|---:|
| **`40msg / 6KB`** | `79.68%` (`149/187`) | **`83.96%` (`157/187`)** | **`+8` (`+4.28 pp`, `[+1.17, +7.73]`, `8/0`, $p = 7.81 \times 10^{-3}$)** | **`0.6176 → 0.6820` (`+0.0644`)** |
| **`6msg / 6KB`** | `65.24%` (`122/187`) | **`68.98%` (`129/187`)** | **`+7` (`+3.74 pp`, `[+0.00, +8.33]`, `10/3`, $p = 0.0923$)** | **`0.6103 → 0.6777` (`+0.0674`)** |
| **`40msg / 200KB`** | `88.24%` (`165/187`) | **`89.84%` (`168/187`)** | **`+3` (`+1.60 pp`, `3/0`, $p = 0.250$)** | **`0.6197 → 0.6837` (`+0.0640`)** |

- At `40msg/6KB`, **every single individual layer went zero-broken** (`Spectrography v5 6/0` $p=0.0312$, `Constellation v4 5/0`, `ACR v4 5/0`, `Concept 6/0` $p=0.0312$), **`full` beat every individual layer (`8/0`, $p = 7.81\times 10^{-3}$)**, and **Turn MRR rose `+0.0644`** (more than **2×** the MRR gain of any single layer alone — clear super-additive harmony!).

---

## 3. Previously Untouched Held-Out Benchmarks (Re-Evaluated on Frozen Harmony v7.2)

> **Provenance:** `BEAM 1M` was pristine untouched on frozen Harmony v6.1 (`22.87%`, `+21`, $p=0.0504$); `ConvoMem --rest` and `LongMemEval-S` were pristine untouched on frozen Harmony v5. All three are shown below on the same frozen Harmony v7.2 binary alongside their original pristine-untouched milestones.

### A. BEAM 1M — 35 One-Million-Token Conversations (`N = 625` Questions, `5,357` Gold Turns, `74,630` Messages, `1.10 ms/q`)

| Budget | `ConversationsV2` | `Harmony v6` *(pristine untouched)* | **Harmony v7.2 (`full`)** | v7.2 Individual Layers & Highlights |
|---|---:|---:|---:|---|
| **`40msg / 6KB`** *(Pri)* | `22.48%` (`1204/5357`) | `22.87%` (`+21`, $p=0.0504$) | **`22.74%` (`+14`, MRR `0.4604`)** | All 4 layers positive (`Spec +13`, `Const +7`, **`ACR +18` $p=0.030$**, `Concept +11`); `instruction_following +4.55 pp`, `temporal_reasoning +3.15 pp` |
| **`6msg / 6KB`** | `12.92%` (`692/5357`) | `12.92%` (`0`, MRR `0.4454`) | `12.90%` (`-1`, **MRR `0.4491`**) | **`Spectrography v5 +25` (`51/26`, $p = 5.87 \times 10^{-3}$, MRR `0.4570`)** |
| **`40msg / 24KB`** | `24.98%` (`1338/5357`) | `25.24%` (`+14`, MRR `0.4601`) | **`25.20%` (`+12`, MRR `0.4630`)** | All 4 layers positive (`Spec +19` $p=0.027$, `ACR +12` $p=0.043$, `Concept +12` $p=0.023$, `Const +3`) |

### B. ConvoMem `--rest` — 27 New Personas (`N = 793` Questions, `957` Gold Turns, `92,952` Messages)

Directly comparable to published baselines in [docs/CONVERSATION_SEARCH.md](CONVERSATION_SEARCH.md):

| Method | 40msg / 6KB *(Primary)* | 6msg / 6KB | 40msg / 24KB | Turn MRR (40/6) | Neural Model? |
|---|---:|---:|---:|---:|---|
| `Dialogue` / `BM25` (published) | `70.95%` / `71.47%` | — | — | — | No |
| `MiniLM` / `BM25 + MiniLM` (published) | `77.53%` / `79.94%` | — | — | — | Yes (MiniLM) |
| `Spectral ConversationsV1` (published) | `79.83%` | — | — | — | No |
| `Spectral ConversationsV2` (`lexical`) | `82.65%` (`791/957`) | `65.31%` (`625/957`) | `83.18%` (`796/957`) | `0.5381` | No |
| `Harmony v5` *(pristine untouched)* | `83.91%` (`+12`, $p=0.0428$) | `70.43%` (`+49`, $p=6.8\times 10^{-10}$) | `84.95%` (`+17`, $p=1.5\times 10^{-3}$) | `0.5844` | No |
| **Spectral Harmony v7.2 (`full`)** | **`84.01%` (`804/957`)** | **`71.58%` (`685/957`)** | **`84.64%` (`810/957`)** | **`0.5770`** | **No** |

- **`40msg/6KB` (Primary):** **`+13` exact turns (`+1.36 pp`, 95% CI `[+0.31, +2.39]`, `19/6`, $p = 0.0146$)**, beating `BM25 + MiniLM` by **`+4.07 pp`** and `MiniLM` by **`+6.48 pp`** with zero model. All 4 layers positive, **0 negative categories**.
- **`6msg/6KB`:** **All-time high `+60` exact turns (`+6.27 pp`, 95% CI `[+4.67, +7.96]`, `66/6`, $p = 7.26 \times 10^{-14}$)**, Session Recall **`83.07% → 86.94%` (`+3.87 pp`)**, **5/5 categories improved** (`preference +9.88 pp`, `changing +8.54 pp`, `implicit_connection +6.02 pp`, `assistant_facts +3.25 pp`, `user +1.26 pp`), all 4 layers positive.
- **`40msg/24KB`:** **`+14` turns (`18/4`, $p = 4.34 \times 10^{-3}$)**, `ACR 7/0` ($p=0.0156$), `Concept 3/0`.

### C. LongMemEval-S (`N = 470` Answerable Questions, `890` Gold Sessions, `886` Gold Turns, `231,595` Turns, `1.10 ms/q`)

#### Standard LongMemEval-S Session Retrieval

| Mode | Session R@5 *(All-Gold)* | Session R@10 *(All-Gold)* | Session R@40t *(All-Gold)* | Session MRR |
|---|---:|---:|---:|---:|
| `ConversationsV2` (`lexical`) | `91.69%` (`88.51%`) | `95.17%` (`92.55%`) | `96.85%` (`95.11%`) | `0.9275` |
| `Harmony v5` *(pristine untouched)* | `91.69%` (`88.94%`) | `95.73%` (`93.40%`, `6/1`) | `97.30%` (`95.96%`) | `0.9308` |
| **Spectral Harmony v7.2 (`full`)** | **`91.91%`** (`88.72%`) | **`95.96%`** (**`93.83%`**, **`7/0`**, $p=0.0156$) | **`97.42%`** (**`96.17%`**) | **`0.9283`** |

- **Session R@5 & R@10 gains (`lexical → v7.2 full`):** `single-session-preference` R@5 **`76.67% → 80.00% (+3.33 pp)`** / R@10 **`83.33% → 90.00% (+6.67 pp)`**; `multi-session` R@5 **`88.29% → 89.56% (+1.27 pp)`** / R@10 **`93.67% → 94.30% (+0.63 pp)`**; `temporal-reasoning` R@10 **`93.93% → 95.00% (+1.07 pp)`**; `single-session-user 100%`, `single-session-assistant 100%`, `knowledge-update 99.31%`. Zero sessions broken at R@10 (`7/0`).

#### Exact Turn-Level Recall on LongMemEval-S (`886` Gold Turns)

| Budget | `ConversationsV2` | `Harmony v5` *(untouched)* | **Harmony v7.2 (`full`)** | v7.2 Δ Turns (95% CI, McNemar $p$) | Turn MRR |
|---|---:|---:|---:|---|---:|
| **`6msg / 6KB`** | `75.28%` (`667/886`) | `79.12%` (`+34`) | **`79.23%` (`702/886`)** | **`+35` (`+3.95 pp`, `[+2.56, +5.44]`, `42/7`, $p = 3.62 \times 10^{-7}$)** | **`0.7080 → 0.7417` (`+0.0337`)** |
| **`40msg / 6KB`** | `90.97%` (`806/886`) | `91.42%` (`+4`) | **`92.10%` (`816/886`)** | **`+10` (`+1.13 pp`, `[+0.00, +2.23]`, `17/7`, $p = 0.0639$)** | **`0.7145 → 0.7442` (`+0.0297`)** |
| **`40msg / 200KB`** | `95.03%` (`842/886`) | `95.49%` (`+4`) | **`96.28%` (`853/886`)** | **`+11` (`+1.24 pp`, `[+0.46, +2.04]`, `12/1`, $p = 3.42 \times 10^{-3}$)** | **`0.7152 → 0.7470` (`+0.0318`)** |

- On **all three budgets**, `full` **beats every single individual layer** (at `6msg/6KB`, `Spectrography v5 +13` $p=7.2\times 10^{-3}$, `Constellation +6`, `ACR +8` $p=0.0215$, `Concept +9` $p=0.0490$ → **`full +35`**; at `40msg/200KB`, **`12/1`**, $p=3.42\times 10^{-3}$).

---

## 4. Core Multi-Session Development & Diagnostic Suites (Frozen Harmony v7.2)

### A. LoCoMo — All 10 Conversations (`N = 1,438` Exact 1-to-1 Aligned Questions, `2,132` Gold Turns, `0.54 ms/q`)

*(Exact 1-to-1 alignment against `locomo-rows.jsonl` skips `qi = 32` in conv 0.)*

| Method | 6msg / 6KB Recall | 40msg / 6KB Recall | 40msg / 24KB Recall | 6msg MRR | 40msg MRR | Latency |
|---|---:|---:|---:|---:|---:|---:|
| Dense Embeddings (`MiniLM`, pub) | `33.55%` | `60.45%` | — | — | — | — |
| `BM25 + MiniLM` (pub) | `44.61%` | `70.67%` | — | — | — | — |
| `BM25` (pub / frozen) | `45.22%` | `62.43%` / `66.21%` | — | — | — | — |
| `ConversationsV2` (`lexical`) | `55.96%` (`1193/2132`) | `78.99%` (`1684/2132`) | `79.08%` (`1686/2132`) | `0.5510` | `0.5654` | `0.10 ms/q` |
| **Spectral Harmony v7.2 (`full`)** | **`58.86%` (`1255/2132`)** | **`80.11%` (`1708/2132`)** | **`80.44%` (`1715/2132`)** | **`0.5816`** | **`0.5942`** | **`0.54 ms/q`** |

- **`6msg/6KB`:** **`+62` turns (`+2.91 pp`, `95/33`, $p = 3.81 \times 10^{-8}$)**, all 4 individual layers statistically significant (`Spec +31`, `Const +25`, `ACR +15`, `Concept +17` `20/3`), all 3 categories improved.
- **`40msg/6KB`:** **`+24` turns (`+1.13 pp`, `38/14`, $p = 1.20 \times 10^{-3}$)**, Turn MRR `+0.0288`, all 3 categories positive.

### B. REALTALK (`N = 661` Questions, `1,151` Gold Sessions, `0.57 ms/q`)

| Budget | `ConversationsV2` | **Harmony v7.2 (`full`)** | Δ Sessions (95% CI, $p$) | Session MRR |
|---|---:|---:|---|---:|
| **`6msg / 6KB`** | `60.90%` (`701/1151`) | **`64.38%` (`741/1151`)** | **`+40` (`+3.48 pp`, `[+2.04, +4.92]`, `54/14`, $p = 1.11 \times 10^{-6}$)** | `0.7440 → 0.7565` (`+0.0125`) |
| **`40msg / 6KB`** | `84.36%` (`971/1151`) | **`86.01%` (`990/1151`)** | **`+19` (`+1.65 pp`, `[+0.78, +2.58]`, `23/4`, $p = 3.11 \times 10^{-4}$)** | `0.7646 → 0.7739` (`+0.0093`) |
| **`40msg / 24KB`** | `85.75%` (`987/1151`) | **`87.58%` (`1008/1151`)** | **`+21` (`+1.82 pp`)** | `0.7647 → 0.7743` (`+0.0096`) |

- Zero negative categories at both `6msg/6KB` (`cat 1 +5.18 pp`, `cat 2 +1.26 pp`, `cat 3 +1.13 pp`) and `40msg/6KB` (`cat 1 +2.90 pp`, `cat 2 97.48%`, `cat 3 78.53%`).

### C. ConvoMem-20 (`N = 588` Questions, `710` Gold Sessions, `67,918` Messages, `0.93 ms/q`)

- **`6msg/6KB`:** **All-time high `80.00% → 84.37%` (`+31` sessions / `+4.37 pp`, `38/7`, $p = 3.12 \times 10^{-6}$)**, MRR `+0.0122`, **0 negative categories** (`implicit_connection +6.61 pp`, `changing +5.04 pp`, `preference +5.04 pp`, `user +4.24 pp`, `assistant_facts 99.12%`), all 4 individual layers positive.
- **`40msg/6KB`:** `94.65% → 94.37%` (`-2`, `2/4`, $p = 0.688$ n.s., MRR `+0.0064`, `preference +0.84 pp`). **`40msg/24KB`:** `94.65%` (`MRR +0.0066`).

### D. BEAM `100K` + `500K` (`55` Ultra-Long Chats, `984` Questions, `3,774` Gold Turns, `43,790` Messages, `1.38 ms/q`)

- **`40msg/6KB` (Primary):** **All 4 individual layers are statistically significant ($p < 0.013$)** — `Spectrography v5 +26` (`38.34%`, $p=0.0120$), `Constellation v4 +26` (`38.34%`, $p=3.84\times 10^{-3}$), **`ACR v4 +37` (`38.63%`, `57/20`, $p=2.93\times 10^{-5}$ — beating `BM25+MiniLM user-only` `38.47%` with zero model!)**, **`Concept Bridge +32` (`38.50%`, `53/21`, $p=2.56\times 10^{-4}$)**, and **`full +21` (`38.21%`, `73/52`, $p=0.0732$)** (`instruction_following +1.95 pp`, `knowledge_update +1.65 pp`, `information_extraction +1.30 pp`, `multi_session_reasoning +1.18 pp`, `preference_following +0.71 pp`).
- **`6msg/6KB`:** `26.87% → 26.66%` (`-8`, $p=0.543$ n.s.; `Spectrography v5 +10` MRR `0.5066`). **`40msg/24KB`:** `43.72% → 44.09%` (`+14`, all 4 individual layers positive).

---

## 5. Zero-Shot BEIR & 57,000-Memory Production Scale

### A. Zero-Shot BEIR Scientific & Biomedical Retrieval (`isolate_notes = true`, zero tuning)

| Dataset | Mode | nDCG@10 | Recall@10 | Recall@40 | Latency |
|---|---|---:|---:|---:|---:|
| **BEIR SciFact** (`809` qs, `5,183` papers) | `lexical → full` | `0.6130 → 0.6044` | `77.82% → 77.94%` *(ACR `78.19%`)* | **`87.74% → 88.23%`** (`+0.49 pp`) | `1.48 ms/q` |
| **BEIR NFCorpus** (`324` qs, `3,633` papers) | `lexical → full` | **`0.2824 → 0.2837`** *(ACR `0.2846`)* | **`13.56% → 13.78%`** *(ACR `13.81%`)* | **`21.02% → 21.58%`** (`+0.56 pp`) | `1.17 ms/q` |

### B. 57,000-Memory Production Brain (`brain50k_b`, 186 MB `memory.db`, `Visibility::Private`, unloaded)

| Mode | Index Build (57k msgs) | 6msg p50 | 40msg p50 | 40msg p95 | Rescued Hits (12 probes, 40msg / 6msg) |
|---|---:|---:|---:|---:|---:|
| `lexical` | `3.00 s` | `1.10 ms` | `1.91 ms` | `3.63 ms` | `0 / 0` |
| `spectrogram` (v5) | `3.00 s` | `1.15 ms` | `1.20 ms` | `1.33 ms` | `45 / 11` |
| `constellation` (v4) | `3.00 s` | `1.38 ms` | `1.43 ms` | `2.03 ms` | `11 / 3` |
| `acr` (v4 Bigram + PMI) | `3.00 s` | `1.46 ms` | `1.52 ms` | `1.72 ms` | `4 / 3` |
| `concept` (cached stems) | `3.00 s` | `1.40 ms` | `1.44 ms` | `1.93 ms` | `0 / 1` |
| **`full` (Harmony v7.2)** | **`3.00 s`** | **`2.84 ms`** | **`2.82 ms`** | **`5.12 ms`** | **`69 / 17`** |

---

## 6. Honest Trade-Offs

1. **Zero-Model Semantic Ceiling vs. Dense Neural Embeddings:** Harmony v7.2 beats `BM25 + MiniLM` by `+4.07 pp` on `ConvoMem --rest` (`84.01%` vs `79.94%`), beats `BM25 + MiniLM` by `+9.44 pp` on `LoCoMo 40msg` (`80.11%` vs `70.67%`), hits **`95.96%` Session R@10 (`7/0`) on LongMemEval-S** and **`90.71%` Session R@10 / `83.96%` Turn `40/6KB` (`8/0`, $p=7.8\times 10^{-3}$) on 474-session LongMemEval-M** — all with zero model. On pure zero-overlap long-form paraphrase outside the deterministic English concept lattice and brain-local PMI history, optional BYO `Embedder` via `conversation_index_cached` remains additive (`86.83%` on ConvoMem with MiniLM).
2. **Answer quality.** [The QA report](HARMONY_QA.md) measures answer accuracy with a separate reader and judge. Comparing systems requires matching datasets, context budgets and grading methods.
3. **Minor Noise on Tight Budgets of Synthetic Assistant Sets (`ConvoMem-20 40msg/6KB` `-2`, $p=0.69$; `BEAM 100K+500K 6msg/6KB` `-8`, $p=0.54$; `BEAM 1M 6msg/6KB` `-1`, $p=1.00$):** All statistically indistinguishable from zero, paired with strong MRR lifts (`+0.006` to `+0.067`) and highly significant gains across `ConvoMem-20 6msg` (`+31`, $p=3.1\times 10^{-6}$), `ConvoMem --rest 6msg` (`+60`, $p=7.3\times 10^{-14}$), `REALTALK` (`+40` / `+19`), `LoCoMo` (`+62` / `+24`), `LongMemEval-S` (`+35` / `+11`), and `LongMemEval-M` (`+8`, `8/0`, $p=7.8\times 10^{-3}$).
