//! The RPC dispatcher: one arm per [`RpcMethod`], each a thin adapter onto the
//! SAME `api` function the corresponding `#[tauri::command]` calls — zero
//! duplicated logic between transports (docs/client-server.md §4: the methods
//! are today's Tauri commands, renamed nothing).

use ronna_contracts::{RpcError, RpcErrorCode, RpcMethod};
use serde::Serialize;
use serde_json::Value;

use crate::api;
use crate::app_context::AppContext;

/// Run one method to completion. `progress` receives interim strings from
/// long-running methods (provider preflight); the WS layer turns them into
/// `ServerMessage::Progress` frames.
///
/// `SubscribeEventBus` never reaches this function — attaching a push sink
/// needs the connection itself, so the WS layer intercepts it before
/// dispatch. The arm below is the type-system-enforced reminder.
pub async fn dispatch(
    ctx: &AppContext,
    method: RpcMethod,
    progress: api::Progress,
) -> Result<Value, RpcError> {
    match method {
        RpcMethod::SubscribeEventBus { .. } => Err(RpcError {
            code: RpcErrorCode::Internal,
            message: "subscribe_event_bus is handled by the connection layer".into(),
        }),

        RpcMethod::LogFrontend { tag, msg } => {
            api::log_frontend(tag, msg);
            ok(())
        }

        // ─── Providers ────────────────────────────────────────────────
        RpcMethod::ProbeProvider { type_id } => ok(api::probe_provider(ctx, type_id).await?),
        RpcMethod::ListProviderInstances {} => ok(api::list_provider_instances(ctx).await?),
        RpcMethod::GetProviderConfig { provider_id } => {
            ok(api::get_provider_config(ctx, provider_id).await?)
        }
        RpcMethod::SaveProviderConfig { provider_id, config } => {
            ok(api::save_provider_config(ctx, provider_id, config).await?)
        }
        RpcMethod::SaveProviderInstance { id, type_id, name, config } => {
            ok(api::save_provider_instance(ctx, id, type_id, name, config).await?)
        }
        RpcMethod::DeleteProviderInstance { provider_id } => {
            ok(api::delete_provider_instance(ctx, provider_id).await?)
        }
        RpcMethod::ListModels { provider_id } => ok(api::list_models(ctx, provider_id).await?),
        RpcMethod::ListAllModels {} => ok(api::list_all_models(ctx).await?),
        RpcMethod::ProviderPreflight { provider_id } => {
            ok(api::provider_preflight(ctx, provider_id, progress).await?)
        }
        RpcMethod::StartProviderAuth { provider_type, config } => {
            ok(api::start_provider_auth(ctx, provider_type, config).await?)
        }
        RpcMethod::PollProviderAuth { provider_type, config, poll_data } => {
            ok(api::poll_provider_auth(ctx, provider_type, config, poll_data).await?)
        }
        RpcMethod::GetModelSelectorAction { provider_id } => {
            ok(api::get_model_selector_action(ctx, provider_id).await?)
        }
        RpcMethod::OnModelSelectorActionClicked { provider_id } => {
            ok(api::on_model_selector_action_clicked(ctx, provider_id).await?)
        }
        RpcMethod::RecentModels { limit } => ok(api::recent_models(ctx, limit).await?),
        RpcMethod::FrequentModels { limit, exclude_ids } => {
            ok(api::frequent_models(ctx, limit, exclude_ids).await?)
        }

        // ─── Search providers ─────────────────────────────────────────
        RpcMethod::ListSearchProviders {} => ok(api::list_search_providers(ctx).await?),
        RpcMethod::ListSearchProviderConfigs {} => {
            ok(api::list_search_provider_configs(ctx).await?)
        }
        RpcMethod::SaveSearchProvider { id, provider_type, name, api_key } => {
            ok(api::save_search_provider(ctx, id, provider_type, name, api_key).await?)
        }
        RpcMethod::DeleteSearchProvider { id } => ok(api::delete_search_provider(ctx, id).await?),
        RpcMethod::SearchWeb { provider_key, query, max_results } => {
            ok(api::search_web(ctx, provider_key, query, max_results).await?)
        }

        // ─── Projects ─────────────────────────────────────────────────
        RpcMethod::ListProjects {} => ok(api::list_projects(ctx).await?),
        RpcMethod::AddProject { project } => ok(api::add_project(ctx, project).await?),
        RpcMethod::UntrackProject { project_id } => {
            ok(api::untrack_project(ctx, project_id).await?)
        }

        // ─── Sessions ─────────────────────────────────────────────────
        RpcMethod::CreateSession { project_path } => {
            ok(api::create_session(ctx, project_path).await?)
        }
        RpcMethod::StartSession { session_id, profile_id, branch } => {
            ok(api::start_session(ctx, session_id, profile_id, branch).await?)
        }
        RpcMethod::ListSessions {} => ok(api::list_sessions(ctx).await?),
        RpcMethod::DestroySession { session_id } => {
            ok(api::destroy_session(ctx, session_id).await?)
        }
        RpcMethod::ListProfiles { project_path } => ok(api::list_profiles(project_path)?),

        // ─── Git ──────────────────────────────────────────────────────
        RpcMethod::ListBranches { project_path } => ok(api::list_branches(project_path)?),

        // ─── Conversations ────────────────────────────────────────────
        RpcMethod::CreateConversation { provider_id, external_id, display_name, vendor } => {
            ok(api::create_conversation(ctx, provider_id, external_id, display_name, vendor).await?)
        }
        RpcMethod::ListConversations {} => ok(api::list_conversations(ctx).await?),
        RpcMethod::DeleteConversation { conversation_id } => {
            ok(api::delete_conversation(ctx, conversation_id).await?)
        }
        RpcMethod::SetConversationSearchProvider { conversation_id, key } => {
            ok(api::set_conversation_search_provider(ctx, conversation_id, key).await?)
        }
        RpcMethod::SetConversationReasoning { conversation_id, reasoning } => {
            ok(api::set_conversation_reasoning(ctx, conversation_id, reasoning).await?)
        }
        RpcMethod::ListBlocks { conversation_id } => {
            ok(api::list_blocks(ctx, conversation_id).await?)
        }
        RpcMethod::RenderConversation { conversation_id } => {
            ok(api::render_conversation(ctx, conversation_id).await?)
        }
        RpcMethod::FindBlock { block_id } => ok(api::find_block(ctx, block_id).await?),
        RpcMethod::ForkConversation {
            conversation_id,
            block_id,
            provider_id,
            external_id,
            display_name,
            vendor,
            search_provider_key,
            reasoning,
        } => ok(api::fork_conversation(
            ctx,
            conversation_id,
            block_id,
            provider_id,
            external_id,
            display_name,
            vendor,
            search_provider_key,
            reasoning,
        )
        .await?),
        RpcMethod::UnlinkConversation { conversation_id } => {
            ok(api::unlink_conversation(ctx, conversation_id).await?)
        }
        RpcMethod::ListBranchPoints { conversation_id } => {
            ok(api::list_branch_points(ctx, conversation_id).await?)
        }
        RpcMethod::SaveDraft { conversation_id, blocks } => {
            ok(api::save_draft(ctx, conversation_id, blocks).await?)
        }
        RpcMethod::LoadDraft { conversation_id } => {
            ok(api::load_draft(ctx, conversation_id).await?)
        }

        // ─── Turn/agency intents ──────────────────────────────────────
        RpcMethod::PromoteDraft { conversation_id } => {
            api::promote_draft(ctx, conversation_id);
            ok(())
        }
        RpcMethod::AppendUserMessage { conversation_id, blocks } => {
            api::append_user_message(ctx, conversation_id, blocks);
            ok(())
        }
        RpcMethod::ForkAndSend {
            conversation_id,
            block_id,
            edit,
            new_thread,
            provider_id,
            external_id,
            display_name,
            vendor,
            reasoning,
        } => ok(api::fork_and_send(
            ctx,
            conversation_id,
            block_id,
            edit,
            new_thread,
            provider_id,
            external_id,
            display_name,
            vendor,
            reasoning,
        )
        .await?),
        RpcMethod::InterruptConversation { conversation_id } => {
            api::interrupt_conversation(ctx, conversation_id);
            ok(())
        }
        RpcMethod::SubmitApprovalDecision {
            conversation_id,
            request_block_id,
            decision,
            system_reason,
            user_reason,
        } => {
            api::submit_approval_decision(
                ctx,
                conversation_id,
                request_block_id,
                decision,
                system_reason,
                user_reason,
            );
            ok(())
        }
        RpcMethod::UnlatchConversation { conversation_id } => {
            api::unlatch_conversation(ctx, conversation_id);
            ok(())
        }
        RpcMethod::UnlatchAll {} => {
            api::unlatch_all(ctx);
            ok(())
        }
    }
}

/// Serialize a method result into the response envelope's `result` slot.
fn ok<T: Serialize>(value: T) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError {
        code: RpcErrorCode::Internal,
        message: format!("result serialization failed: {e}"),
    })
}
