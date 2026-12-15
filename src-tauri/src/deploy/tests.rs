use super::*;
use crate::ci::tests::{client, fake, repo_ci};
use crate::testutil::{Sandbox, git_ok};

// Fixtures shaped like the team's deploy pipelines (a `case` on the target that maps each to its
// secrets, a `*)` that refuses the rest, a site chosen by a variable), with made-up names.

const EIGHT_TARGETS: &str = r#"# Deploys a built image to one instance.
when:
  - event: deployment

labels:
  instance: ${CI_PIPELINE_DEPLOY_TARGET}

steps:
  - name: environment
    image: alpine
    commands:
      - |
        case "${CI_PIPELINE_DEPLOY_TARGET}" in
          prod)     SECRET_PATH=APP_PROD_ENV ;;
          staging)  SECRET_PATH=APP_STAGING_ENV ;;
          dev)      SECRET_PATH=APP_DEV_ENV ;;
          demo)     SECRET_PATH=APP_DEMO_ENV ;;
          north)    SECRET_PATH=APP_NORTH_ENV ;;
          south)    SECRET_PATH=APP_SOUTH_ENV ;;
          east)     SECRET_PATH=APP_EAST_ENV ;;
          west)     SECRET_PATH=APP_WEST_ENV ;;
          *)
            echo "ERROR: no path is mapped for target '${CI_PIPELINE_DEPLOY_TARGET}' (add it)"
            exit 1
            ;;
        esac
        echo "deploying to ${CI_PIPELINE_DEPLOY_TARGET}"
"#;

const THREE_TARGETS: &str = r#"when:
  - event: deployment
steps:
  - name: environment
    commands:
      - |
        case "${CI_PIPELINE_DEPLOY_TARGET}" in
          prod)     SECRET_PATH=B_PROD_ENV ;;
          staging)  SECRET_PATH=B_STAGING_ENV ;;
          dev)      SECRET_PATH=B_DEV_ENV ;;
          *)
            echo "no such target"; exit 1 ;;
        esac
"#;

const NO_LIST: &str = r#"when:
  - event: deployment
labels:
  instance: ${CI_PIPELINE_DEPLOY_TARGET}
steps:
  - name: summary
    commands:
      - |
        word() {
          case "$1" in
            prod)  printf 'production' ;;
            *)     printf '%s' "$1" ;;
          esac
        }
        echo "deploy to $(word "${CI_PIPELINE_DEPLOY_TARGET}")"
"#;

const SITE_CENSUS: &str = r#"when:
  - event: deployment
    evaluate: 'SITE in ["census", "all"]'
steps:
  - name: check
    commands:
      - |
        case "$CI_PIPELINE_DEPLOY_TARGET" in
          prod|staging|dev) ;;
          *)
            echo "census is not deployed to $CI_PIPELINE_DEPLOY_TARGET"
            exit 0
            ;;
        esac
"#;

const SITE_STAFF: &str = r#"when:
  - event: deployment
    evaluate: 'SITE in ["staff", "all"]'   # the staff site, or all of them
"#;

const WHICH_SITE: &str = r#"when:
  - event: deployment
    evaluate: 'not (SITE in ["staff", "student", "chat", "census", "all"])'
"#;

const BUILD: &str = r#"when:
  - event: [push, manual]
    branch: dev
steps:
  - name: build
    commands:
      - case "${CI_PIPELINE_DEPLOY_TARGET}" in nope) ;; esac
"#;

#[test]
fn reads_targets_and_variables_from_deploy_pipelines() {
    assert_eq!(
        case_targets(EIGHT_TARGETS),
        [
            "prod", "staging", "dev", "demo", "north", "south", "east", "west"
        ]
    );
    assert_eq!(case_targets(THREE_TARGETS), ["prod", "staging", "dev"]);
    assert!(
        case_targets(NO_LIST).is_empty(),
        "a case on $1 is not one on the target"
    );
    assert_eq!(case_targets(SITE_CENSUS), ["prod", "staging", "dev"]);

    for text in [
        EIGHT_TARGETS,
        THREE_TARGETS,
        NO_LIST,
        SITE_CENSUS,
        SITE_STAFF,
        WHICH_SITE,
    ] {
        assert!(runs_on_deployment(text), "{text}");
    }
    assert!(!runs_on_deployment(BUILD));
    assert!(runs_on_deployment("when:\n  event: [push, deployment]\n"));
    assert!(runs_on_deployment(
        "when:\n  event:\n    - push\n    - deployment\nsteps: []\n"
    ));
    assert!(!runs_on_deployment(
        "when:\n  event:\n    - push\n  branch: deployment\n"
    ));
    assert!(!runs_on_deployment(
        "# event: deployment\nwhen:\n  event: push\n"
    ));

    let staff = evaluate_choices(SITE_STAFF);
    assert_eq!(staff.len(), 1);
    assert_eq!(staff[0].name, "SITE");
    assert_eq!(staff[0].values, ["staff", "all"]);
    assert_eq!(
        evaluate_choices(WHICH_SITE)[0].values,
        ["staff", "student", "chat", "census", "all"]
    );
    assert!(evaluate_choices(EIGHT_TARGETS).is_empty());
}

#[test]
fn reads_a_commits_deploy_pipelines_from_its_config_folder() {
    let sb = Sandbox::new();
    let repo = sb.repo("app");
    let first = sb.commit_at(
        &repo,
        &[
            ("woodpecker/build.yml", BUILD),
            ("woodpecker/deploy.yml", THREE_TARGETS),
            ("woodpecker/notify.sh", "echo hi\n"),
        ],
        "ci: build and deploy",
        (1_700_000_100, "+0200"),
        None,
    );
    let second = sb.commit_at(
        &repo,
        &[
            ("woodpecker/deploy.yml", EIGHT_TARGETS),
            ("woodpecker/deploy-census.yml", SITE_CENSUS),
            ("woodpecker/deploy-staff.yml", SITE_STAFF),
            ("woodpecker/deploy-which-site.yml", WHICH_SITE),
        ],
        "ci: more targets and sites",
        (1_700_000_200, "+0200"),
        None,
    );

    let old = read_pipelines(&repo, &first, "woodpecker/").unwrap();
    assert_eq!(old.targets, ["prod", "staging", "dev"]);
    assert_eq!(old.files, ["woodpecker/deploy.yml"]);
    assert!(old.variables.is_empty());

    let new = read_pipelines(&repo, &second, "woodpecker").unwrap();
    assert_eq!(
        new.targets,
        [
            "prod", "staging", "dev", "demo", "north", "south", "east", "west"
        ]
    );
    assert_eq!(new.variables.len(), 1);
    assert_eq!(
        new.variables[0].values,
        ["census", "all", "staff", "student", "chat"]
    );
    assert!(!new.files.contains(&"woodpecker/build.yml".to_string()));
    assert_eq!(
        new.variables[0].files,
        [
            "woodpecker/deploy-census.yml",
            "woodpecker/deploy-staff.yml",
            "woodpecker/deploy-which-site.yml"
        ]
    );

    // No config path on the server: Woodpecker's own defaults.
    let third = sb.commit_at(
        &repo,
        &[(".woodpecker/deploy.yaml", THREE_TARGETS)],
        "ci: the default folder",
        (1_700_000_300, "+0200"),
        None,
    );
    assert_eq!(
        read_pipelines(&repo, &third, "").unwrap().files,
        [".woodpecker/deploy.yaml"]
    );
}

#[test]
fn merges_targets_with_the_default_first_then_pipelines_history_and_own() {
    let pipelines: Vec<String> = ["staging", "prod", "dev"].map(String::from).to_vec();
    let history: Vec<String> = ["north", "prod", "old"].map(String::from).to_vec();
    let names = |ts: &[Target]| ts.iter().map(|t| t.name.clone()).collect::<Vec<_>>();

    let plain = merge(&pipelines, &history, &Settings::default());
    assert_eq!(names(&plain), ["prod", "staging", "dev", "north", "old"]);
    assert!(plain[0].default && plain[0].in_pipelines && plain[0].in_history);
    let old = plain.iter().find(|t| t.name == "old").unwrap();
    assert!(old.in_history && !old.in_pipelines && !old.added);

    let set = Settings {
        default: Some("staging".into()),
        hidden: vec!["dev".into()],
        added: vec!["lab".into(), "prod".into()],
        ..Settings::default()
    };
    let merged = merge(&pipelines, &history, &set);
    assert_eq!(
        names(&merged),
        ["staging", "prod", "north", "old", "lab", "dev"]
    );
    assert!(merged[0].default);
    assert!(merged.last().unwrap().hidden);
    assert!(merged.iter().find(|t| t.name == "lab").unwrap().added);

    // No prod anywhere: the first that is not hidden.
    let none: Vec<String> = Vec::new();
    let only = Settings {
        hidden: vec!["a".into()],
        ..Settings::default()
    };
    assert_eq!(
        default_target(&["a".into(), "b".into()], &none, &only).as_deref(),
        Some("b")
    );
}

fn deployment(number: u64, target: &str, status: &str, commit: &str) -> String {
    format!(
        r#"{{"number":{number},"event":"deployment","status":"{status}","branch":"dev","deploy_to":"{target}","commit":"{commit}","message":"m","author":"olga","created":{number},"started":{number},"finished":{}}}"#,
        if status == "running" { 0 } else { number + 5 }
    )
}

fn push(number: u64, commit: &str) -> String {
    format!(
        r#"{{"number":{number},"event":"push","status":"success","branch":"dev","commit":"{commit}","message":"m","author":"ivan","created":{number},"started":{number},"finished":{number}}}"#
    )
}

#[test]
fn finds_where_each_target_is_and_a_failed_deploy_does_not_move_it() {
    let (c1, c2, c3) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
    let page = format!(
        "[{}]",
        [
            deployment(130, "prod", "failure", &c3),
            deployment(129, "staging", "running", &c3),
            deployment(128, "prod", "success", &c2),
            push(127, &c2),
            deployment(126, "staging", "success", &c1),
            deployment(125, "prod", "success", &c1),
        ]
        .join(",")
    );
    let (base, seen) = fake(vec![(
        "GET",
        "/api/repos/7/pipelines?page=1&perPage=50&event=deployment",
        200,
        &page,
    )]);
    let env = environments(&client(&base), &repo_ci(&base), &[], HISTORY_PAGES).unwrap();
    let at: Vec<(String, String, u64)> = env
        .deployed
        .iter()
        .map(|d| (d.target.clone(), d.commit.clone(), d.number))
        .collect();
    assert_eq!(
        at,
        [
            ("prod".into(), c2.clone(), 128),
            ("staging".into(), c1.clone(), 126)
        ]
    );
    assert_eq!(env.deployed[0].when, 133);
    assert_eq!(env.running.len(), 1);
    assert_eq!(
        (env.running[0].number, env.running[0].target.as_str()),
        (129, "staging")
    );
    assert_eq!(env.history, ["prod", "staging"]);
    assert_eq!(seen.lock().unwrap().len(), 1, "a short page is the last");

    // A full page where every known target is found is the last one read; an unknown target
    // reads on.
    let full = format!(
        "[{}]",
        (0..50)
            .map(|i| deployment(
                500 - i,
                if i % 2 == 0 { "prod" } else { "staging" },
                "success",
                &c1
            ))
            .collect::<Vec<_>>()
            .join(",")
    );
    let (base, seen) = fake(vec![
        (
            "GET",
            "/api/repos/7/pipelines?page=1&perPage=50&event=deployment",
            200,
            &full,
        ),
        (
            "GET",
            "/api/repos/7/pipelines?page=2&perPage=50&event=deployment",
            200,
            "[]",
        ),
    ]);
    let known = ["prod".to_string(), "staging".to_string()];
    environments(&client(&base), &repo_ci(&base), &known, HISTORY_PAGES).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    let known = ["prod".to_string(), "demo".to_string()];
    environments(&client(&base), &repo_ci(&base), &known, HISTORY_PAGES).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);
    // A re-read while a deployment runs: the newest page only, whatever is still missing.
    environments(&client(&base), &repo_ci(&base), &known, 1).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[test]
fn finds_a_commits_passed_build() {
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    let manual = push(118, &b).replace(r#""event":"push""#, r#""event":"manual""#);
    let page = format!("[{},{}]", push(121, &a), manual);
    let (base, seen) = fake(vec![(
        "GET",
        "/api/repos/7/pipelines?page=1&perPage=50&event=push,manual&status=success",
        200,
        &page,
    )]);
    let (wp, ci) = (client(&base), repo_ci(&base));
    assert_eq!(build_of(&wp, &ci, &b).unwrap().unwrap().number, 118);
    assert_eq!(
        build_of(&wp, &ci, &a.to_uppercase())
            .unwrap()
            .unwrap()
            .number,
        121
    );
    assert!(build_of(&wp, &ci, &"c".repeat(40)).unwrap().is_none());
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[test]
fn tells_forward_back_and_diverged_moves() {
    let sb = Sandbox::new();
    let repo = sb.repo("app");
    let mut main = Vec::new();
    for i in 1..=10 {
        main.push(sb.commit(&repo, "a.txt", &format!("main {i}")));
    }
    git_ok(&repo, &["checkout", "-q", "-b", "side", &main[4]]);
    let s1 = sb.commit(&repo, "b.txt", "side 1");
    let s2 = sb.commit(&repo, "b.txt", "side 2");
    let no_fetch = || -> Result<(), String> { panic!("no fetch needed") };

    let fwd = movement(&repo, &main[2], &main[9], no_fetch).unwrap();
    assert_eq!(
        (fwd.kind.as_str(), fwd.ahead, fwd.behind),
        ("forward", 7, 0)
    );
    assert_eq!(fwd.adds.len(), 7);
    assert_eq!(fwd.adds[0].subject, "main 10");
    assert!(fwd.drops.is_empty() && !fwd.fetched);

    let back = movement(&repo, &main[9], &main[6], no_fetch).unwrap();
    assert_eq!(
        (back.kind.as_str(), back.ahead, back.behind),
        ("back", 0, 3)
    );
    assert_eq!(back.drops[0].subject, "main 10");

    let other = movement(&repo, &s2, &main[6], no_fetch).unwrap();
    assert_eq!(
        (other.kind.as_str(), other.ahead, other.behind),
        ("diverged", 2, 2)
    );
    assert_eq!(other.drops[1].oid, s1);

    let same = movement(&repo, &main[3], &main[3], no_fetch).unwrap();
    assert_eq!(same.kind, "same");

    // The target's commit is not here: one fetch, then "unknown" if it is still missing.
    let mut fetches = 0;
    let missing = movement(&repo, &"d".repeat(40), &main[9], || {
        fetches += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        (missing.kind.as_str(), missing.fetched, fetches),
        ("unknown", true, 1)
    );
}

#[test]
fn sends_the_deploy_to_the_builds_number_with_target_and_variables() {
    let commit = "46423a91".to_string() + &"0".repeat(32);
    let started =
        r#"{"number":131,"event":"deployment","status":"pending","deploy_to":"prod","commit":"x"}"#;
    let (base, seen) = fake(vec![(
        "POST",
        "/api/repos/7/pipelines/118?event=deployment&deploy_to=prod&SITE=all",
        200,
        started,
    )]);
    let d = Deploy {
        build: 118,
        commit: commit.clone(),
        target: "prod".into(),
        variables: vec![
            Variable {
                name: "SITE".into(),
                value: "staff".into(),
            },
            Variable {
                name: "SITE".into(),
                value: "all".into(),
            },
        ],
        task: String::new(),
    };
    assert_eq!(d.title(), "Deploy 46423a91 to prod");
    let out = deploy(&client(&base), &repo_ci(&base), &d).unwrap();
    assert_eq!(out.message, "Pipeline 131 deploys 46423a91 to prod.");
    assert_eq!(out.number, Some(131));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer wp-token"));
    assert_eq!(seen[0].body, "");

    let with_task = Deploy {
        task: "migrate db".into(),
        variables: vec![Variable {
            name: "NOTE".into(),
            value: "a&b c".into(),
        }],
        ..d.clone()
    };
    assert_eq!(
        with_task.path(7),
        "/api/repos/7/pipelines/118?event=deployment&deploy_to=prod&deploy_task=migrate%20db&NOTE=a%26b%20c"
    );

    let refused = |d: Deploy| d.check().unwrap_err();
    assert_eq!(
        refused(Deploy {
            build: 0,
            ..d.clone()
        }),
        "No passed build of 46423a91: its image does not exist."
    );
    assert!(
        refused(Deploy {
            target: "prod stage".into(),
            ..d.clone()
        })
        .contains("not a target")
    );
    assert!(
        refused(Deploy {
            variables: vec![Variable {
                name: "deploy_to".into(),
                value: "dev".into()
            }],
            ..d.clone()
        })
        .contains("request's own")
    );
    assert!(
        refused(Deploy {
            variables: vec![Variable {
                name: "1X".into(),
                value: "".into()
            }],
            ..d.clone()
        })
        .contains("not a variable name")
    );
}

#[test]
fn keeps_settings_and_remembers_the_variables_of_each_target() {
    let store = Store::in_memory();
    assert_eq!(settings(&store, "r1"), Settings::default());
    let s = Settings {
        default: Some("staging".into()),
        hidden: vec!["dev".into(), "bad name".into()],
        added: vec!["lab".into()],
        ..Settings::default()
    };
    save_settings(&store, "r1", &s).unwrap();
    let kept = settings(&store, "r1");
    assert_eq!(kept.default.as_deref(), Some("staging"));
    assert_eq!(kept.hidden, ["dev"]);

    let d = Deploy {
        build: 5,
        commit: "a".repeat(40),
        target: "prod".into(),
        variables: vec![Variable {
            name: "SITE".into(),
            value: "chat".into(),
        }],
        task: String::new(),
    };
    remember(&store, "r1", &d).unwrap();
    assert_eq!(settings(&store, "r1").values["prod"][0].value, "chat");
    remember(
        &store,
        "r1",
        &Deploy {
            variables: vec![],
            ..d
        },
    )
    .unwrap();
    assert!(!settings(&store, "r1").values.contains_key("prod"));

    // Back to nothing set: the entry goes.
    save_settings(&store, "r1", &Settings::default()).unwrap();
    assert!(!store.prefs(PREF).unwrap().contains_key("r1"));
}
