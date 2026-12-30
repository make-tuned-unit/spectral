use super::*;
use serde_json::{json, Value};

fn make(root: &Path, task: Task, events: &[Vec<(&str, &str)>], q: Value) -> Result<Args> {
    let inputs = root.join("inputs");
    fs::create_dir_all(&inputs)?;
    let mut docs = File::create(inputs.join("history.jsonl"))?;
    let mut choices = File::create(inputs.join("decisions.jsonl"))?;
    for (e, ep) in events.iter().enumerate() {
        let mut known = Vec::new();
        for (i, &(role, text)) in ep.iter().enumerate() {
            let key = format!("{e}-{i}");
            writeln!(
                docs,
                "{}",
                json!({"episode":format!("e-{e}"),"step":i,"role":role,"text":text,"key":key})
            )?;
            if matches!(task, Task::Reentry | Task::Relabel) {
                if role == "observation" {
                    known.push(text);
                    if known.len() >= 3 {
                        let section = &known[known.len().saturating_sub(5)..];
                        writeln!(choices, "{}", json!({"key":key,"text":section.join("\n")}))?;
                    }
                }
            } else if role == "action" {
                writeln!(choices, "{}", json!({"key":key,"text":known.join("\n")}))?;
            } else {
                known.push(text);
            }
        }
    }
    fs::write(inputs.join("queries.jsonl"), format!("{q}\n"))?;
    Ok(Args {
        inputs,
        task,
        output: root.join("results.jsonl"),
        run: Run::Both,
        no_vectors: true,
        prefix_vectors: None,
        iteration: 0,
        trace: None,
        follow_up_checks: false,
        action_margins: false,
    })
}

#[test]
fn every_retriever_runs_without_labels_and_honors_the_requested_scope() -> Result<()> {
    let d = tempfile::tempdir()?;
    let args = make(
        d.path(),
        Task::Mem2act,
        &[
            vec![
                ("user", "User: My kettle is teal."),
                ("assistant", "Assistant: A teal kettle!"),
            ],
            vec![
                ("user", "User: My kettle is teal."),
                ("tool", "Tool: teal kettle"),
            ],
            vec![("user", "User: a small fork")],
        ],
        json!({"key":"q","text":"teal kettle"}),
    )?;
    run(&args)?;
    let result: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    let methods = result["methods"].as_object().unwrap();
    assert!(methods.contains_key("harmony_all") && methods.contains_key("bm25_all"));
    assert!(methods.contains_key("paired_bm25_user_distinct"));
    assert!(methods.contains_key("joined_tfidf_user_distinct"));
    for (name, hits) in methods {
        let h = hits.as_array().unwrap();
        if name.ends_with("_user_distinct") {
            assert!(!h.is_empty() && h.len() <= 2, "{name} {hits}");
            assert!(h.iter().all(|k| k == "0-0" || k == "1-0" || k == "2-0"));
            assert!(!(h.contains(&json!("0-0")) && h.contains(&json!("1-0"))));
        }
    }
    Ok(())
}

#[test]
fn historical_witness_is_the_separate_next_action_and_failed_runs_do_not_overwrite() -> Result<()> {
    let d = tempfile::tempdir()?;
    let args = make(
        d.path(),
        Task::Abcd,
        &[
            vec![
                ("observation", "User: a lid"),
                ("action", "look"),
                ("observation", "broken"),
                ("action", "replace"),
            ],
            vec![
                ("observation", "User: two charges"),
                ("action", "look"),
                ("observation", "too much"),
                ("action", "invoice"),
            ],
            vec![
                ("observation", "User: a lid"),
                ("action", "look"),
                ("observation", "broken"),
            ],
        ],
        json!({"key":"q","text":"User: a lid\nbroken","events":[["observation","User: a lid"],["action","look"],["observation","broken"]]}),
    )?;
    run(&args)?;
    let bytes = fs::read(&args.output)?;
    let result: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(result["methods"]["workflow"][0], "replace");
    for method in [
        "workflow",
        "workflow_distinctive",
        "workflow_latest_overlap",
        "workflow_latest",
    ] {
        let evidence = &result["support"][method];
        assert_eq!(result["methods"][method][0], "replace", "{method}");
        assert_eq!(evidence["anchors"][0]["witness"], "0-3");
        assert_eq!(evidence["anchors"][0]["votes"], 1);
        assert_eq!(evidence["anchors"][0]["shared_actions"], 1);
        assert_eq!(evidence["unfinished"], 1);
        assert_eq!(evidence["episodes"], 3);
        assert_eq!(evidence["alternatives"], 2);
    }
    assert!(result["methods"]["workflow_majority"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(result["methods"].get("logistic").is_some());
    let q = args.inputs.join("queries.jsonl");
    let leaked = json!({"key":"q","text":"User: a lid\nbroken\nunseen", "events":[]});
    fs::write(&q, leaked.to_string())?;
    assert!(run(&args).is_err());
    assert_eq!(fs::read(&args.output)?, bytes);
    let mut bad = leaked;
    bad["expected"] = json!("replace");
    fs::write(&q, bad.to_string())?;
    assert!(Replay::open(&args.inputs).is_err());
    Ok(())
}

#[test]
fn action_margins_are_exported_only_on_request() -> Result<()> {
    let d = tempfile::tempdir()?;
    let run_of = |action: &'static str| {
        vec![
            ("observation", "User: a lid"),
            ("action", "look"),
            ("observation", "broken"),
            ("action", action),
        ]
    };
    let mut args = make(
        d.path(),
        Task::Abcd,
        &[run_of("replace"), run_of("replace"), run_of("refund")],
        json!({"key":"q","text":"User: a lid\nbroken","events":[["observation","User: a lid"],["action","look"],["observation","broken"]]}),
    )?;
    run(&args)?;
    let plain: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    let support = plain["support"]["workflow"].as_object().unwrap();
    assert!(!support.contains_key("runner_up_share"));
    let anchors = support["anchors"].as_array().unwrap();
    assert_eq!(anchors.len(), 2);
    for anchor in anchors {
        assert!(anchor.get("weight").is_none() && anchor.get("score").is_none());
    }

    fs::remove_file(&args.output)?;
    args.action_margins = true;
    run(&args)?;
    let mut detailed: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    let mut shares = 0;
    for support in detailed["support"].as_object_mut().unwrap().values_mut() {
        let support = support.as_object_mut().unwrap();
        let share = support.remove("runner_up_share").expect("a share or null");
        let anchors = support["anchors"].as_array_mut().unwrap();
        assert_eq!(share.is_null(), anchors.is_empty());
        if let Some(share) = share.as_f64() {
            assert!((0.0..=1.0).contains(&share));
            shares += 1;
        }
        for anchor in anchors {
            let anchor = anchor.as_object_mut().unwrap();
            assert!(anchor.remove("weight").unwrap().as_f64().unwrap() > 0.0);
            assert!(anchor.remove("score").unwrap().is_number());
        }
    }
    assert!(shares > 0);
    // Asking for the margins changes nothing else in the output.
    assert_eq!(detailed, plain);
    Ok(())
}

#[test]
fn replay_is_conservative_on_an_unseen_order_and_checks_every_possible_answer() -> Result<()> {
    let d = tempfile::tempdir()?;
    let a = ("observation", "Observation: Starting");
    let b = ("observation", "Observation: Inspecting");
    let c = ("observation", "Observation: Ready");
    let initial = ("action", "Action: Check");
    let one = vec![
        a,
        initial,
        b,
        ("action", "Action: Test"),
        c,
        ("action", "Action: Restore"),
    ];
    let two = vec![
        a,
        initial,
        b,
        ("action", "Action: Live"),
        c,
        ("action", "Action: Hold"),
    ];
    let query = |events: [(&str, &str); 3]| json!({"key":"q","text":events.map(|(_,s)|s).join("\n"),"events":events});
    let args = make(
        d.path(),
        Task::Reentry,
        &[one.clone(), two, one],
        query([a, b, c]),
    )?;
    run(&args)?;
    let result: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    let trace = &result["trace"];
    assert_eq!(trace["episodes"], 3);
    assert_eq!(trace["majority"][1], 2);
    assert_eq!(trace["common"], json!([]));
    assert_eq!(trace["check"]["steps_back"], 1);
    assert_eq!(trace["check"]["worst_remaining"], 1);
    assert_eq!(trace["check"]["choices"][0]["kept"], json!(["1-4"]));
    assert_eq!(
        trace["check"]["choices"][1]["kept"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(result["methods"]["spectral_ending"], json!([]));
    fs::remove_file(&args.output)?;
    fs::write(
        args.inputs.join("queries.jsonl"),
        query([b, a, c]).to_string(),
    )?;
    run(&args)?;
    let swapped: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    assert_eq!(swapped["trace"]["paths"], json!([]));
    assert!(swapped["trace"]["check"].is_null());
    for method in [
        "ordered_scan",
        "spectral_path",
        "spectral_ending",
        "shortest_span",
    ] {
        assert_eq!(swapped["methods"][method], json!([]));
    }
    Ok(())
}

#[test]
fn follow_up_checks_are_exported_only_on_request() -> Result<()> {
    let d = tempfile::tempdir()?;
    let a = ("observation", "Observation: Starting");
    let b = ("observation", "Observation: Inspecting");
    let c = ("observation", "Observation: Staged");
    let e = ("observation", "Observation: Ready");
    let run_of = |first: &'static str, second: &'static str, last: &'static str| {
        vec![
            a,
            ("action", first),
            b,
            ("action", second),
            c,
            ("action", "Action: Wait"),
            e,
            ("action", last),
        ]
    };
    // Three continuations that no single earlier record separates.
    let runs = [
        run_of("Action: Check", "Action: Test", "Action: Restore"),
        run_of("Action: Check", "Action: Live", "Action: Hold"),
        run_of("Action: Probe", "Action: Test", "Action: Hold"),
        run_of("Action: Probe", "Action: Live", "Action: Retry"),
    ];
    let events = [a, c, e];
    let query = json!({"key":"q","text":events.map(|(_,s)|s).join("\n"),"events":events});
    let mut args = make(d.path(), Task::Reentry, &runs, query)?;
    run(&args)?;
    let plain: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    let check = &plain["trace"]["check"];
    assert_eq!(check["steps_back"], 3);
    assert_eq!(check["alternatives"], 3);
    assert_eq!(check["worst_remaining"], 2);
    let answers = check["choices"].as_array().unwrap();
    assert_eq!(answers.len(), 2);
    assert!(answers.iter().all(|c| c.get("then").is_none()));

    fs::remove_file(&args.output)?;
    args.follow_up_checks = true;
    run(&args)?;
    let mut followed: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    for answer in followed["trace"]["check"]["choices"]
        .as_array_mut()
        .unwrap()
    {
        let then = answer
            .as_object_mut()
            .unwrap()
            .remove("then")
            .expect("a second read separates the rest");
        assert_eq!(then["steps_back"], 5);
        assert_eq!(then["alternatives"], 2);
        assert_eq!(then["worst_remaining"], 1);
        // Certainty ends the proposals.
        assert!(then["choices"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["remaining"] == 1 && c.get("then").is_none()));
    }
    // Asking for the follow-ups changes nothing else in the output.
    assert_eq!(followed, plain);
    Ok(())
}

#[test]
fn operations_use_only_named_inputs_and_are_separate_from_blind_questions() -> Result<()> {
    let d = tempfile::tempdir()?;
    let question = |events: Value| json!({"key":"q","text":"again","events":events});
    let mut args = make(
        d.path(),
        Task::Operations,
        &[
            vec![("user", "User: green"), ("assistant", "Assistant: trees")],
            vec![("user", "User: cobalt"), ("assistant", "Assistant: kettle")],
        ],
        question(json!([["operation", "findItem"], ["input", "kettleType"]])),
    )?;
    run(&args)?;
    let result: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    for name in ["joined_bm25", "hint_bm25", "exchange", "harmony_exchange"] {
        let key = format!("{name}_user_distinct");
        assert_eq!(result["methods"][&key][0], "1-0", "{key}");
    }
    assert_eq!(result["methods"]["direct_user_distinct"], json!([]));
    args.task = Task::Mem2act;
    assert!(run(&args).is_err());
    args.task = Task::Operations;
    for invalid in [
        json!([]),
        json!([["input", "type"]]),
        json!([["operation", "_"]]),
        json!([["operation", "find"], ["value", "cobalt"]]),
        json!([["operation", "find"], ["input", "type"], ["input", "size"]]),
        json!([["operation", "find"], ["input", "type"], ["input", "type"]]),
    ] {
        fs::write(
            args.inputs.join("queries.jsonl"),
            question(invalid).to_string(),
        )?;
        assert!(run(&args).is_err());
    }
    Ok(())
}

#[test]
fn transfer_rejects_misaligned_partitions_and_never_shares_history() -> Result<()> {
    let d = tempfile::tempdir()?;
    let args = make(
        d.path(),
        Task::Transfer,
        &[
            vec![
                ("user", "User: My kettle is teal."),
                ("assistant", "Assistant: The teal kettle."),
            ],
            vec![("user", "User: My kettle is red.")],
        ],
        json!({"key":"k","text":"red kettle"}),
    )?;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(args.inputs.join("queries.jsonl"))?,
        "{}",
        json!({"key":"l","text":"teal kettle"})
    )?;
    let parts = args.inputs.join("partitions.jsonl");
    for (first, n, m) in [
        ("l", 2, 1),
        ("k", 1, 2),
        ("k", 0, 3),
        ("k", 2, 0),
        ("k", 2, 2),
        ("k", 2, 1),
    ] {
        fs::write(
            &parts,
            format!(
                "{}\n{}\n",
                json!({"key":first,"rows":n}),
                json!({"key":"l","rows":m})
            ),
        )?;
        if (first, n, m) != ("k", 2, 1) {
            assert!(run(&args).is_err());
            assert!(!args.output.exists());
            continue;
        }
        run(&args)?;
        let result: Vec<Value> = read(&args.output)?;
        assert_eq!(result.len(), 2);
        for (i, row) in result.iter().enumerate() {
            for (_, hits) in row["methods"].as_object().unwrap() {
                assert!(hits
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|k| k.as_str().unwrap().starts_with(&format!("{i}-"))));
            }
            assert_eq!(
                row["methods"]["harmony_user_distinct"],
                json!([format!("{i}-0")])
            );
        }
    }
    Ok(())
}

#[test]
fn structural_replay_keeps_each_path_and_withholds_a_split() -> Result<()> {
    let d = tempfile::tempdir()?;
    let query = |last: &str| {
        let events = [
            ("observation", "Observation: load 17"),
            ("observation", "Observation: wait"),
            ("observation", last),
        ];
        json!({"key":"q","text":events.map(|(_,s)|s).join("\n"),"events":events})
    };
    let run_with = |end| {
        vec![
            ("observation", "Observation: load 4"),
            ("action", "Action: poll"),
            ("observation", "Observation: wait"),
            ("action", "Action: poll"),
            ("observation", "Observation: wait"),
            ("action", "Action: check"),
            ("observation", end),
            ("action", "Action: record"),
        ]
    };
    let args = make(
        d.path(),
        Task::Relabel,
        &[
            run_with("Observation: stop 4"),
            run_with("Observation: stop 7"),
        ],
        query("Observation: stop 17"),
    )?;
    run(&args)?;
    let p: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    assert_eq!(p["methods"]["pattern_bound"], json!(["0-6"]));
    assert_eq!(p["methods"]["pattern_bound_path"], json!([]));
    assert_eq!(p["methods"]["pattern_independent"], json!([]));
    assert_eq!(
        p["patterns"]["pattern_independent"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(p["patterns"]["pattern_bound"].as_array().unwrap().len(), 2);
    assert_eq!(p["methods"]["ordered_scan"], json!([]));
    fs::remove_file(&args.output)?;
    fs::write(
        args.inputs.join("queries.jsonl"),
        query("Observation: stop 19").to_string(),
    )?;
    run(&args)?;
    let p: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    assert_eq!(p["methods"]["pattern_bound"], json!(["1-6"]));
    Ok(())
}

#[test]
fn stage_trace_is_opaque_and_matches_untraced_predictions() -> Result<()> {
    let d = tempfile::tempdir()?;
    let mut args = make(
        d.path(),
        Task::Operations,
        &[
            vec![
                ("user", "User: check forecast please"),
                ("assistant", "Assistant: which city coordinates?"),
                ("user", "User: 42.36 -71.06"),
            ],
            vec![
                ("user", "User: check forecast please"),
                ("assistant", "Assistant: duplicate prompt"),
            ],
        ],
        json!({"key":"q","text":"forecast","events":[["operation","getForecast"],["input","coordinates"]]}),
    )?;
    args.run = Run::Engine;
    run(&args)?;
    let untraced = fs::read(&args.output)?;
    let trace_path = d.path().join("trace.jsonl");
    args.trace = Some(trace_path.clone());
    run(&args)?;
    assert_eq!(fs::read(&args.output)?, untraced);
    let raw = fs::read_to_string(&trace_path)?;
    assert!(!raw.contains("42.36") && !raw.contains("forecast"));
    let row: Value = serde_json::from_str(raw.trim())?;
    assert_eq!(row["key"], "q");
    let probes = row["detail_probes"].as_object().unwrap();
    assert_eq!(probes.len(), row["methods"].as_object().unwrap().len());
    assert_eq!(probes["harmony_aligned_bm25f_clar_fu_user_distinct"], true);
    assert_eq!(probes["harmony_exchange_user_distinct"], false);
    let m = &row["methods"]["harmony_details_user_distinct"];
    assert_eq!(m["packed"][0], "0-0");
    assert!(!m["exchange"].as_array().unwrap().is_empty());
    assert!(!m["fusion"].as_array().unwrap().is_empty());
    assert!(m["packing_drops"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d[0] == "1-0" && d[1] == "duplicate"));
    Ok(())
}

#[test]
fn clarification_ablations_and_next_user_controls_verify_and_respect_budget() -> Result<()> {
    let d = tempfile::tempdir()?;
    let args = make(
        d.path(),
        Task::Operations,
        &[
            vec![
                ("user", "User: Give me the 10-day weather forecast."),
                (
                    "assistant",
                    "Assistant: Could you please provide your latitude and longitude?",
                ),
                (
                    "user",
                    "User: 34.0522, -118.2437, Los Angeles California.",
                ),
                (
                    "assistant",
                    "Assistant: Fetching the forecast for 34.0522, -118.2437 at those latitude and longitude coordinates.",
                ),
            ],
            vec![
                ("user", "User: Check the forecast for Mars."),
                (
                    "assistant",
                    "Assistant: Could you please provide your latitude and longitude?",
                ),
                ("user", "User: I don't want to share that information."),
            ],
        ],
        json!({"key":"q","text":"10-day weather forecast","events":[["operation","Daily Forecast"],["input","latitude"],["input","longitude"]]}),
    )?;
    run(&args)?;
    let result: Value = serde_json::from_slice(&fs::read(&args.output)?)?;
    let methods = result["methods"].as_object().unwrap();
    // Unchanged engine arms do not pull 0-2 via clarification; BM25F arms also abstain on refusal 1-2.
    assert!(!methods["harmony_details_user_distinct"]
        .as_array()
        .unwrap()
        .contains(&json!("1-2")));
    for arm in ["bm25f_user_distinct", "detail_bm25f_user_distinct"] {
        assert!(!methods[arm].as_array().unwrap().contains(&json!("1-2")));
    }
    // Opt-in clarification and M1-02/M1-03 arms recover 0-2 and still abstain on refusal 1-2.
    for arm in [
        "clarification_user_distinct",
        "detail_clarification_user_distinct",
        "harmony_clarification_user_distinct",
        "harmony_details_clarification_user_distinct",
        "detail_bm25f_clarification_user_distinct",
        "harmony_aligned_details_clarification_user_distinct",
        "harmony_ex100_aligned_details_clarification_user_distinct",
        "harmony_details_bm25f_clarification_user_distinct",
        "harmony_aligned_bm25f_clarification_user_distinct",
        "harmony_ex100_aligned_bm25f_clarification_user_distinct",
        "detail_bm25f_clar_fu_user_distinct",
        "harmony_aligned_bm25f_clar_fu_user_distinct",
    ] {
        let hits = methods[arm].as_array().unwrap();
        assert!(hits.contains(&json!("0-2")), "{arm} missed 0-2: {hits:?}");
        assert!(
            !hits.contains(&json!("1-2")),
            "{arm} falsely included refusal 1-2: {hits:?}"
        );
    }
    // Simple next-user control expands blindly without filtering refusals.
    assert!(methods.contains_key("hint_bm25_next_user_user_distinct"));
    assert!(methods.contains_key("joined_bm25_next_user_user_distinct"));
    assert!(methods.contains_key("bm25_next_user_user_distinct"));
    Ok(())
}

#[test]
fn workflow_cue_benchmark_distinguishes_absence_and_never_writes_the_terms() -> Result<()> {
    let d = tempfile::tempdir()?;
    let mut args = make(
        d.path(),
        Task::WorkflowCues,
        &[vec![
            ("observation", "User: a parcel"),
            ("action", "inspect"),
        ]],
        json!({"key":"q","text":"User: a parcel","events":[["observation","User: a parcel"]]}),
    )?;
    args.run = Run::Engine;
    run(&args)?;
    let contents = fs::read_to_string(&args.output)?;
    assert!(!contents.contains("parcel") && !contents.contains("inspect"));
    let rows: Vec<Value> = read(&args.output)?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["queries"], 1);
    assert_eq!(rows[1]["witness"], "0-1");
    assert_eq!(rows[1]["proof"].as_str().unwrap().len(), 64);
    assert_eq!(rows[2]["key"], "q");
    assert!(rows[2]["witness"].is_null());
    assert!(run(&args).is_err());
    assert_eq!(fs::read_to_string(&args.output)?, contents);
    Ok(())
}

#[test]
fn context_uses_first_transition_per_run_and_keeps_unseen_paths_empty() -> Result<()> {
    let d = tempfile::tempdir()?;
    let mut args = make(
        d.path(),
        Task::WorkflowContext,
        &[
            vec![
                ("observation", "alpha"),
                ("action", "read"),
                ("action", "advance"),
                ("action", "read"),
                ("action", "later"),
            ],
            vec![
                ("observation", "beta"),
                ("action", "read"),
                ("action", "back"),
            ],
            vec![("observation", "alpha"), ("action", "read")],
        ],
        json!({"key":"q","text":"alpha","events":[["observation","alpha"],["action","read"]]}),
    )?;
    run(&args)?;
    let raw = fs::read_to_string(&args.output)?;
    for word in ["alpha", "advance", "back", "later"] {
        assert!(!raw.contains(word));
    }
    let first: Value = serde_json::from_str(&raw)?;
    let choices = first["entries"].as_array().unwrap();
    let keys: HashSet<_> = choices
        .iter()
        .map(|pair| pair[0].as_str().unwrap())
        .collect();
    assert_eq!(keys, HashSet::from(["0-2", "1-2"]));
    assert!(
        (choices
            .iter()
            .map(|pair| pair[1].as_f64().unwrap())
            .sum::<f64>()
            - 1.)
            .abs()
            < 1e-6
    );
    assert!(run(&args).is_err());
    assert_eq!(fs::read_to_string(&args.output)?, raw);
    let mut queries = fs::OpenOptions::new()
        .append(true)
        .open(args.inputs.join("queries.jsonl"))?;
    writeln!(
        queries,
        "{}",
        json!({"key":"bad","text":"","events":[["action","alien"],["action","read"]]})
    )?;
    writeln!(
        queries,
        "{}",
        json!({"key":"done","text":"","events":[["action","later"]]})
    )?;
    writeln!(
        queries,
        "{}",
        json!({"key":"after","text":"never before","events":[["observation","never before"],["action","read"]]})
    )?;
    args.output = d.path().join("again.jsonl");
    run(&args)?;
    let rows: Vec<Value> = read(&args.output)?;
    assert_eq!(rows[0], first);
    assert_eq!(rows[1]["entries"], json!([]));
    assert_eq!(rows[2]["entries"], json!([]));
    assert_eq!(rows[3]["entries"].as_array().unwrap().len(), 2);
    Ok(())
}

#[test]
fn identical_embedding_text_never_lets_a_query_change_training_features() -> Result<()> {
    let d = tempfile::tempdir()?;
    let mut args = make(
        d.path(),
        Task::WorkflowContext,
        &[
            vec![("observation", "same"), ("action", "one")],
            vec![("observation", "other"), ("action", "two")],
        ],
        json!({"key":"q","text":"same","events":[["observation","same"]]}),
    )?;
    args.no_vectors = false;
    let write_vectors = |name: &str, axes: &[usize]| -> Result<()> {
        let path = args.inputs.join(name);
        let mut f = File::create(path.with_extension("vectors"))?;
        f.write_all(b"SPMINI01")?;
        f.write_all(&384u32.to_le_bytes())?;
        f.write_all(&(axes.len() as u64).to_le_bytes())?;
        f.write_all(blake3::hash(&fs::read(path)?).as_bytes())?;
        for &axis in axes {
            for i in 0..384 {
                f.write_all(&f32::from(i == axis).to_le_bytes())?;
            }
        }
        Ok(())
    };
    write_vectors("decisions.jsonl", &[0, 1])?;
    write_vectors("queries.jsonl", &[1])?;
    run(&args)?;
    let first: Vec<Value> = read(&args.output)?;
    assert_eq!(first[0]["entries"][0][0], "1-1");
    args.prefix_vectors = Some(args.inputs.join("decisions.jsonl"));
    args.output = d.path().join("exact.jsonl");
    run(&args)?;
    let exact: Vec<Value> = read(&args.output)?;
    assert_eq!(exact[0]["entries"][0][0], "0-1");
    args.output = d.path().join("reject.jsonl");
    let mut bank = fs::OpenOptions::new()
        .append(true)
        .open(args.inputs.join("decisions.jsonl"))?;
    writeln!(bank, "{}", json!({"key":"extra","text":"same"}))?;
    assert!(run(&args).is_err());
    write_vectors("decisions.jsonl", &[0, 1, 1])?;
    assert!(run(&args).is_err());
    assert!(!args.output.exists());
    Ok(())
}

#[test]
fn return_benchmark_verifies_whole_windows_without_reading_answers() -> Result<()> {
    let d = tempfile::tempdir()?;
    let args = make(
        d.path(),
        Task::WorkflowReturns,
        &[
            vec![
                ("action", "B"),
                ("action", "A"),
                ("observation", "private fixture text"),
                ("action", "B"),
                ("action", "A"),
            ],
            vec![
                ("action", "A"),
                ("action", "B"),
                ("action", "C"),
                ("action", "A"),
                ("action", "B"),
                ("action", "A"),
            ],
            vec![("action", "A"), ("action", "B"), ("observation", "open")],
        ],
        json!({"key":"q","text":"","events":[["action","A"],["action","B"]]}),
    )?;
    run(&args)?;
    let rows: Vec<Value> = read(&args.output)?;
    assert_eq!(rows.len(), 2);
    let checks = rows[1]["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0]["episodes"], 3);
    assert_eq!(checks[0]["returning"], 1);
    assert_eq!(checks[0]["unfinished"], 1);
    assert!(!fs::read_to_string(&args.output)?.contains("fixture text"));
    Ok(())
}
