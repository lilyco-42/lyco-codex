//! Provider catalog and config writes used by the settings panel and sign-in wizard.

use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::TypedRequestError;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ConfigWriteResponse;
use codex_app_server_protocol::ModelProviderConfigWriteParams;
use codex_app_server_protocol::ModelProviderConfigWriteResponse;
use codex_app_server_protocol::ModelProviderDefaultSetParams;
use codex_app_server_protocol::ModelProviderListParams;
use codex_app_server_protocol::ModelProviderListResponse;
use codex_app_server_protocol::ModelProviderSummary;
use codex_app_server_protocol::ProviderSettingsPatch;
use codex_app_server_protocol::RequestId;
use uuid::Uuid;

pub(crate) const UNCONFIRMED_CREATE: &str =
    "Could not confirm the save. Check the provider list before adding it again.";

pub(crate) enum ProviderWrite {
    Saved(ModelProviderSummary),
    UnconfirmedCreate,
}

pub(crate) async fn list_providers(
    handle: &AppServerRequestHandle,
) -> Result<ModelProviderListResponse, String> {
    handle
        .request_typed(ClientRequest::ModelProviderList {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: ModelProviderListParams {},
        })
        .await
        .map_err(request_error)
}

pub(crate) async fn write_provider(
    handle: &AppServerRequestHandle,
    params: ModelProviderConfigWriteParams,
) -> Result<ProviderWrite, String> {
    let create = matches!(&params.settings, ProviderSettingsPatch::CustomGateway(gateway) if gateway.provider_id.is_none());
    match handle
        .request_typed::<ModelProviderConfigWriteResponse>(
            ClientRequest::ModelProviderConfigWrite {
                request_id: RequestId::String(Uuid::new_v4().to_string()),
                params,
            },
        )
        .await
    {
        Ok(response) => Ok(ProviderWrite::Saved(response.provider)),
        // A lost reply or a failed read-back can follow a committed write.
        Err(err)
            if create
                && match &err {
                    TypedRequestError::Server { source, .. } => source.code == -32603,
                    TypedRequestError::Transport { .. } | TypedRequestError::Deserialize { .. } => {
                        true
                    }
                } =>
        {
            Ok(ProviderWrite::UnconfirmedCreate)
        }
        Err(TypedRequestError::Server { source, .. }) => Err(source.message),
        Err(err) => Err(err.to_string()),
    }
}

pub(crate) async fn set_default_provider(
    handle: &AppServerRequestHandle,
    id: &str,
) -> Result<ConfigWriteResponse, TypedRequestError> {
    handle
        .request_typed(ClientRequest::ModelProviderDefaultSet {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: ModelProviderDefaultSetParams {
                provider_id: id.into(),
            },
        })
        .await
}

/// Write the default provider and its model together so new sessions cannot
/// inherit a model that belongs to the previous provider.
pub(crate) async fn set_provider_and_model(
    handle: &AppServerRequestHandle,
    id: &str,
    model: &str,
    provider: Option<serde_json::Value>,
) -> Result<ConfigWriteResponse, TypedRequestError> {
    use codex_app_server_protocol::ConfigBatchWriteParams;
    use codex_app_server_protocol::ConfigEdit;
    use codex_app_server_protocol::MergeStrategy;

    let replace = |key_path, value| ConfigEdit {
        key_path,
        value,
        merge_strategy: MergeStrategy::Replace,
    };
    let mut edits = vec![
        replace("model_provider".into(), id.into()),
        replace("model".into(), model.into()),
    ];
    if let Some(provider) = provider {
        edits.insert(0, replace(format!("model_providers.{id}"), provider));
    }
    handle
        .request_typed(ClientRequest::ConfigBatchWrite {
            request_id: RequestId::String(Uuid::new_v4().to_string()),
            params: ConfigBatchWriteParams {
                edits,
                file_path: None,
                expected_version: None,
                reload_user_config: true,
            },
        })
        .await
}

pub(crate) fn save_api_key(env_key: &str, key: &str) -> std::io::Result<()> {
    let path = codex_model_provider_info::lyco_provider_key_path(env_key)?;
    codex_utils_path::write_atomically(&path, key)
}

pub(crate) fn override_reason(response: ConfigWriteResponse) -> String {
    response
        .overridden_metadata
        .map(|metadata| metadata.message)
        .unwrap_or_else(|| "A higher-priority setting overrides this choice.".into())
}

pub(super) fn request_error(err: TypedRequestError) -> String {
    if unsupported_method(&err) {
        return "Update the connected app server to browse model providers.".into();
    }
    format!("Could not load model providers: {err}")
}

pub(super) fn unsupported_method(err: &TypedRequestError) -> bool {
    matches!(err, TypedRequestError::Server { method, source }
        if source.code == -32601
            || (source.code == -32600
                && source
                    .message
                    .starts_with(&format!("Invalid request: unknown variant `{method}`"))))
}
