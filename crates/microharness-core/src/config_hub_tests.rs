//! The config tests that reach the hub (start-up, the conversation's prompt
//! rules, the shadow text): they live here because the config crate cannot see
//! those. The fixtures are the config crate's, through its `test-support` feature.

mod anonymous {
    use std::path::PathBuf;

    use microharness_config::anonymous::tests::*;
    use microharness_config::anonymous::*;
    use microharness_config::config::tests::fatal;
    use crate::test_config::micro_unloaded;
    use microharness_config::config;

    #[test]
    fn without_the_flag_a_plain_folder_is_refused_and_with_it_accepted() {
        let a = plain_folder_unloaded(None);
        allow(false);
        let refused = fatal(crate::startup::require_microspace());
        assert!(refused.contains("is not a microspace") && refused.contains("--anonymous"), "{refused}");
        // still refused once its state dir exists (a folder opened anonymously before)
        std::fs::create_dir_all(microprotocol_util::anonymous_state_dir(&microprotocol_util::microspace_root())).unwrap();
        assert!(fatal(crate::startup::require_microspace()).contains("is not a microspace"));
        allow(true);
        assert!(crate::startup::require_microspace().is_ok());
        assert!(active(), "and that existing state dir does not make it a microspace");
        // the home directory, flag or not
        std::env::set_current_dir(a.m.env.home()).unwrap(); // the guard freezes the launch dir
        assert!(fatal(crate::startup::require_microspace()).contains("refusing to run in the home directory"));
        // nor anything holding it: the home's parent, and /
        for holder in [a.m.env.root.clone(), PathBuf::from("/")] {
            std::env::set_current_dir(&holder).unwrap();
            let refused = fatal(crate::startup::require_microspace());
            assert!(refused.contains("refusing to open") && refused.contains("it holds the home directory"), "{refused}");
        }
        // a folder beside the home is fine
        std::env::set_current_dir(&a.folder).unwrap();
        assert!(crate::startup::require_microspace().is_ok());
    }

    #[test]
    fn an_anonymous_session_keeps_its_dotdir_in_the_state_dir_and_reads_the_global_config_alone() {
        let a = plain_folder(None);
        let root = a.folder.display().to_string();
        let dotdir = a.m.env.state_dir().join("anonymous").join(microprotocol_util::anonymous_slug(&root));
        assert!(active());
        let c = config::cfg();
        assert_eq!(c.microspace, root);
        assert_eq!(c.microspace_dotdir, dotdir, "microprotocol's anonymous state dir");
        assert_eq!(c.agents_dir, dotdir.join("agents"));
        // what a child is given: this process sets no variable of its own (052737)
        let given = microprotocol_util::microspace_env_pairs().into_iter().find(|(k, _)| *k == microprotocol_util::MICROSPACE_DOTDIR_ENV_VAR);
        assert_eq!(given.map(|(_, v)| v), Some(dotdir.display().to_string()));
        assert_eq!(c.inference.allowed, None, "every provider the global config defines");
        assert_eq!(c.inference.default_provider, "fake");
        assert_eq!(c.toolbox.transfer_dir, microprotocol_util::realpath(&dotdir.join("transfer")));
        assert!(crate::conversation::new_path().starts_with(dotdir.join("agents")));
        // a config planted in the state dir is never read: not even parsed
        std::fs::create_dir_all(&dotdir).unwrap();
        std::fs::write(dotdir.join("config.toml"), "not [valid toml").unwrap();
        std::fs::write(dotdir.join("config.local.toml"), "[toolbox]\nrules = 3\n").unwrap();
        a.m.reload().expect("the state dir holds no config tier");
        assert!(active(), "the state dir existing changes nothing");
        assert!(!a.folder.join(".microspace").exists(), "nothing is written into the folder");
    }

    #[test]
    fn an_anonymous_session_defaults_tmpdir_to_its_dotdir() {
        let global = {
            let probe = micro_unloaded();
            probe.env.default_global_config().replace("TMPDIR = { path = \"$/tmp/\", override = \"ok\" }", "")
        };
        let a = plain_folder(Some(global));
        let tmpdir = config::toolbox::env_get(&config::cfg().toolbox.env, "TMPDIR").cloned().expect("a TMPDIR row");
        assert_eq!(tmpdir.value, config::cfg().microspace_dotdir.join("tmp").display().to_string());
        assert_eq!((tmpdir.override_policy.as_str(), tmpdir.source.as_str()), ("ok", "anonymous"));
        crate::startup::ensure_anonymous_dirs();
        assert!(config::cfg().microspace_dotdir.join("tmp").is_dir());
        // a microspace has no such default: its config must set it
        std::env::set_current_dir(&a.m.root).unwrap();
        assert!(fatal(a.m.reload()).contains("[toolbox.env] must set TMPDIR"));
    }

    #[test]
    fn the_prompt_says_where_dollar_dollar_is() {
        let _a = plain_folder(None);
        let prompt = crate::conversation::rules::build_system_prompt(&config::cfg().system_prompt);
        let dotdir = config::cfg().microspace_dotdir.display().to_string();
        assert!(prompt.contains("This session is anonymous"), "{prompt}");
        assert!(prompt.contains(&format!("`$(microspace-config)/` is {dotdir}/")), "{prompt}");
    }
}

mod safe_mode {
    use microharness_config::config::safe_mode::tests::*;
    use microharness_config::config::safe_mode::*;
    use crate::test_config::micro_unloaded;
    use microharness_config::config::cfg;

    #[test]
    fn an_unset_python_path_starts_the_session_without_one_and_says_why() {
        let m = micro_unloaded();
        std::fs::remove_file(microprotocol_sandbox::config_tiers::global_local_config_file()).unwrap(); // test_env's python-path
        // no tier names a Python, and PATH is never searched: the session starts, minus the curated .py scripts
        m.reload().unwrap();
        assert_eq!(cfg().toolbox.python, None);
        assert_eq!(crate::startup::script_python(), None);
        let problem = cfg().toolbox.python_problem.clone().unwrap();
        assert!(problem.contains("python-path is not set") && problem.contains("uv python find --managed-python")
                && problem.contains("microspace.local.toml") && problem.contains("config.local.toml"), "{problem}");
        // the test microspace holds a curated .py script: the notice is due
        let notice = crate::startup::python_notice().unwrap();
        assert!(notice.contains("python-path is not set"), "{notice}");
        // with no .py script of the user or microspace to be hurt, there is nothing to say
        for (_, d) in microprotocol_sandbox::scripts::SCRIPT_SUBDIRS {
            for s in microprotocol_sandbox::scripts::load_scripts(&microprotocol_sandbox::scripts::script_dirs(d).unwrap()).unwrap().0.into_iter().filter(|s| !s.builtin) {
                std::fs::remove_file(s.path).unwrap();
            }
        }
        assert_eq!(crate::startup::python_notice(), None);
    }

    #[test]
    fn the_system_prompt_names_the_problems_and_files() {
        let m = micro_unloaded();
        global_with(&m, "op = \"files-write\"", "op = \"files-writ\"");
        let _armed = Armed::new(SafeArgs::default(), false);
        m.reload().unwrap();
        let note = prompt_note(safe());
        assert!(note.contains("unknown op 'files-writ'"));
        assert!(note.contains(&microharness_config::config::global_config_file().display().to_string()));
        assert!(note.contains("unsandboxed edit tool"));
        let prompt = crate::conversation::rules::build_system_prompt_from("base", Some(&[]), Some(&[]), false);
        assert!(prompt.contains("== Safe mode"), "{prompt}");
    }
}

mod warnings {
    use microharness_config::config::tests::TierWrite;
    use crate::test_config::micro;

    #[test]
    fn the_session_warns_of_a_microspace_wildcard_over_the_shipped_defaults() {
        let m = micro();
        m.env.write_global_config(&microharness_config::config::tiers::shipped_defaults());
        m.env.write_tier("ms/.microspace/config.toml", "[toolbox]\nrules = [{ action = \"allow\", op = \"files-read\", path = \"*\" }]\n\
                                                    [toolbox.env]\nTMPDIR = { path = \"$/tmp/\", override = \"ok\" }\n");
        m.reload().unwrap();
        let found = &microharness_config::config::cfg().warnings.shadowing_wildcards;
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].rule.as_str(), &found[0].file), ("allow files-read *", &m.dotdir().join("config.toml")));
        // (the loaded rules carry their paths expanded)
        for path in ["/.ssh/", "/.config/gh/", "/Library/Keychains/", "/fx-agents/secrets/", "/Users/"] {
            assert!(found[0].shadowed.iter().any(|p| p.ends_with(path)), "{path}: {:?}", found[0].shadowed);
        }
        let text = crate::startup::shadow_text(&found[0]);
        assert!(text.starts_with(&format!("microspace toolbox rule 'allow files-read *' in {} shadows the shipped defaults' denies of '{}/",
                                          m.dotdir().join("config.toml").display(), m.env.xdg_config().display())), "{text}");
    }
}
