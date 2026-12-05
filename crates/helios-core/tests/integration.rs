//! Live tests against PostgreSQL: `cargo test -p helios-core --test integration -- --ignored`.

mod common;

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn startup_creates_the_database_and_is_idempotent() {
    let db = common::fresh_database().await;
    let first = common::connect(common::config(&db, &[])).await;
    let status = first.status().await;
    assert!(status.postgres.ok);
    drop(first);
    // Second start on the same database: migrations are already applied.
    let second = common::connect(common::config(&db, &[])).await;
    assert!(second.status().await.postgres.ok);
    drop(second);
    common::drop_database(&db).await;
}

mod providers {
    use std::collections::BTreeMap;

    use helios_core::Error;
    use helios_core::providers::ProviderKind;
    use helios_core::providers::admin::{ModelUpdate, NewModel, NewProvider, ProviderUpdate};
    use helios_core::specialisation::{SolverComplexity, SolverPurpose};

    use super::common;

    fn hf(name: &str, token: &str) -> NewProvider {
        NewProvider {
            kind: ProviderKind::Huggingface,
            name: name.into(),
            config: BTreeMap::new(),
            credentials: BTreeMap::from([("token".to_string(), token.to_string())]),
            enabled: true,
        }
    }

    fn model(id: &str) -> NewModel {
        NewModel {
            model_id: id.into(),
            display_name: None,
            censored: true,
            enabled: true,
            context_window: None,
            purposes: vec![SolverPurpose::Text],
            complexities: SolverComplexity::ALL.to_vec(),
        }
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL"]
    async fn secrets_are_write_only_and_names_unique() {
        let db = common::fresh_database().await;
        let app = common::connect(common::config(&db, &[])).await;

        let created = app.create_provider(hf("Team HF", "hf_plaintext_secret_9876")).await.unwrap();
        let json = serde_json::to_string(&created).unwrap();
        assert!(!json.contains("plaintext_secret"), "{json}");
        assert_eq!(created.credentials["token"].hint.as_deref(), Some("••••9876"));
        let listed = serde_json::to_string(&app.list_providers().await.unwrap()).unwrap();
        assert!(!listed.contains("plaintext_secret"));

        // Case-insensitive uniqueness.
        assert!(matches!(app.create_provider(hf("team hf", "x")).await, Err(Error::Conflict(_))));

        // An update without the secret keeps it.
        let update = ProviderUpdate { name: Some("Renamed".into()), ..Default::default() };
        let updated = app.update_provider(created.id, update).await.unwrap();
        assert_eq!(updated.credentials["token"].hint.as_deref(), Some("••••9876"));

        // Clearing a required secret is refused.
        let clear = ProviderUpdate {
            credentials: BTreeMap::from([("token".to_string(), String::new())]),
            ..Default::default()
        };
        assert!(matches!(app.update_provider(created.id, clear).await, Err(Error::InvalidInput(_))));

        // The encrypted column does not contain the clear text.
        let pool = sqlx::PgPool::connect(common::config(&db, &[]).database_url.expose()).await.unwrap();
        let sealed: Vec<u8> =
            sqlx::query_scalar("SELECT credentials_enc FROM providers").fetch_one(&pool).await.unwrap();
        assert!(!sealed.windows(9).any(|w| w == b"plaintext"));

        // Database constraints back up the code.
        let bad_kind = sqlx::query("INSERT INTO providers (id, kind, name) VALUES (gen_random_uuid(), 'nope', 'n')")
            .execute(&pool)
            .await;
        assert!(bad_kind.is_err());
        pool.close().await;

        let m = app.add_model(created.id, model("meta-llama/Llama")).await.unwrap();
        assert!(m.censored);
        assert!(matches!(app.add_model(created.id, model("meta-llama/Llama")).await, Err(Error::Conflict(_))));
        let m = app
            .update_model(created.id, m.id, ModelUpdate { censored: Some(false), ..Default::default() })
            .await
            .unwrap();
        assert!(!m.censored);

        // Specialisations are stored in canonical order, replaced as a whole and never empty.
        let update = ModelUpdate {
            purposes: Some(vec![SolverPurpose::Video, SolverPurpose::Image, SolverPurpose::Video]),
            complexities: Some(vec![SolverComplexity::High]),
            ..Default::default()
        };
        let m = app.update_model(created.id, m.id, update).await.unwrap();
        assert_eq!(m.purposes, [SolverPurpose::Image, SolverPurpose::Video]);
        let listed = app.list_models(created.id).await.unwrap().remove(0);
        assert_eq!((listed.purposes, listed.complexities), (m.purposes.clone(), vec![SolverComplexity::High]));
        let empty = ModelUpdate { purposes: Some(Vec::new()), ..Default::default() };
        assert!(matches!(app.update_model(created.id, m.id, empty).await, Err(Error::InvalidInput(_))));
        let none = NewModel { complexities: Vec::new(), ..model("other") };
        assert!(matches!(app.add_model(created.id, none).await, Err(Error::InvalidInput(_))));
        app.delete_provider(created.id).await.unwrap();
        assert!(app.list_providers().await.unwrap().is_empty());
        drop(app);
        common::drop_database(&db).await;
    }
}
