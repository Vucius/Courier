use courier_proto::{AccountId, AuthType, IdentityId, IdentitySummary, ProviderKind};
use iced::widget::{checkbox, column, container, row, scrollable, text};
use iced::{Alignment, Background, Border, Element, Font, Length};

use crate::app::Message;
use crate::theme::Palette;

pub struct AccountSetupViewState<'a> {
    pub identities: &'a [IdentitySummary],
    pub trusted_senders: Vec<String>,
    pub editing_account_id: Option<&'a AccountId>,
    pub editing_account_enabled: Option<bool>,
    pub email: &'a str,
    pub provider_kind: ProviderKind,
    pub provider_label: &'a str,
    pub smart_config_active: bool,
    pub manual_config: bool,
    pub auth_type: AuthType,
    pub oauth_client_id: &'a str,
    pub imap_host: &'a str,
    pub imap_port: &'a str,
    pub smtp_host: &'a str,
    pub smtp_port: &'a str,
    pub password: &'a str,
    pub identity_name: &'a str,
    pub identity_email: &'a str,
    pub connection_status: &'a str,
    pub form_error: Option<&'a str>,
    pub post_save_notice: Option<&'a str>,
    pub confirm_delete_account: bool,
    pub pending_delete_identity: Option<&'a IdentityId>,
    pub palette: Palette,
}

pub fn view<'a>(state: AccountSetupViewState<'a>) -> Element<'a, Message> {
    let palette = state.palette;
    let heading = if state.editing_account_id.is_some() {
        "Account Settings"
    } else {
        "Add Mail Account"
    };

    let mut content = column![provider_summary(&state, palette)].spacing(2);

    if let Some(error) = state.form_error {
        content = content.push(
            container(crate::components::notice::inline(
                crate::components::notice::NoticeKind::Error,
                error,
                palette,
            ))
            .padding([4, 12]),
        );
    }

    if let Some(notice) = state.post_save_notice {
        content = content.push(
            container(crate::components::notice::inline(
                crate::components::notice::NoticeKind::Success,
                notice,
                palette,
            ))
            .padding([4, 12]),
        );
    }

    content = content
        .push(crate::components::form::labeled_input(
            "Email",
            "name@example.com",
            state.email,
            Message::AccountEmailChanged,
            palette,
        ))
        .push(manual_config_toggle(state.manual_config, palette));

    if !state.smart_config_active || state.manual_config {
        content = content
            .push(crate::components::form::labeled_input(
                "IMAP",
                "imap.example.com",
                state.imap_host,
                Message::AccountImapHostChanged,
                palette,
            ))
            .push(crate::components::form::labeled_input(
                "IMAP Port",
                "993",
                state.imap_port,
                Message::AccountImapPortChanged,
                palette,
            ))
            .push(crate::components::form::labeled_input(
                "SMTP",
                "smtp.example.com",
                state.smtp_host,
                Message::AccountSmtpHostChanged,
                palette,
            ))
            .push(crate::components::form::labeled_input(
                "SMTP Port",
                "587",
                state.smtp_port,
                Message::AccountSmtpPortChanged,
                palette,
            ));
    } else {
        content =
            content.push(container(automatic_config_notice(&state, palette)).padding([4, 12]));
    }

    if matches!(state.provider_kind, ProviderKind::Gmail) {
        content = content.push(auth_mode_selector(&state.auth_type, palette));
    }

    if matches!(&state.auth_type, AuthType::Password) {
        let placeholder = if matches!(state.provider_kind, ProviderKind::Gmail) {
            "Enter 16-character Google App Password"
        } else {
            "Enter or replace mailbox password"
        };
        content = content.push(crate::components::form::labeled_password_input(
            "Password",
            placeholder,
            state.password,
            Message::AccountPasswordChanged,
            palette,
        ));
        if matches!(state.provider_kind, ProviderKind::Gmail) {
            content = content.push(
                container(crate::components::notice::inline(
                    crate::components::notice::NoticeKind::Info,
                    "Gmail App Password connects directly over IMAP/SMTP without Google Cloud setup. Or switch to OAuth2 (BYOC) above.",
                    palette,
                ))
                .padding([4, 12]),
            );
        }
    } else {
        let client_id_placeholder = if matches!(state.provider_kind, ProviderKind::Gmail) {
            "Your Google OAuth2 Desktop Client ID (BYOC)"
        } else {
            "Optional custom Client ID (leave blank for built-in Outlook ID)"
        };
        content = content.push(crate::components::form::labeled_input(
            "Client ID",
            client_id_placeholder,
            state.oauth_client_id,
            Message::AccountOAuthClientIdChanged,
            palette,
        ));
        let oauth_notice = if state.editing_account_id.is_some() {
            "Click Authorize with OAuth2 below to sign in via your browser (loopback PKCE + OS Keyring)."
        } else if matches!(state.provider_kind, ProviderKind::Gmail) {
            "Save the account first—this window will stay open so you can click Authorize with OAuth2 right away."
        } else {
            "Save the account first, then click Authorize with OAuth2 to sign in via your browser."
        };
        content = content.push(
            container(crate::components::notice::inline(
                crate::components::notice::NoticeKind::Info,
                oauth_notice,
                palette,
            ))
            .padding([4, 12]),
        );
        if let Some(account_id) = state.editing_account_id {
            content = content.push(
                container(crate::components::action_bar::button_secondary(
                    "Authorize with OAuth2",
                    Message::BeginOAuth2(account_id.clone()),
                    palette,
                ))
                .padding([6, 12]),
            );
        }
    }

    if !state.connection_status.trim().is_empty() {
        content = content.push(
            container(connection_status_view(state.connection_status, palette)).padding([4, 12]),
        );
    }

    if state.confirm_delete_account
        && let Some(account_id) = state.editing_account_id
    {
        content = content.push(
            container(delete_account_confirmation(
                state.email,
                account_id.clone(),
                palette,
            ))
            .padding([6, 12]),
        );
    }

    content = content
        .push(container(crate::components::surface::divider(palette)).padding([8, 0]))
        .push(identities_view(
            state.identities,
            state.editing_account_id,
            state.identity_name,
            state.identity_email,
            state.pending_delete_identity,
            palette,
        ));

    if !state.trusted_senders.is_empty() {
        content = content
            .push(container(crate::components::surface::divider(palette)).padding([8, 0]))
            .push(trusted_senders_view(&state.trusted_senders, palette));
    }

    let body = scrollable(content.padding(iced::Padding {
        top: 4.0,
        right: 0.0,
        bottom: 12.0,
        left: 0.0,
    }))
    .height(Length::Fill)
    .width(Length::Fill);

    container(
        column![
            crate::components::surface::header(
                heading,
                crate::components::action_bar::button_ghost_with_icon(
                    "Close",
                    crate::components::icon::Icon::Close,
                    palette.text_muted,
                    Message::CancelActivePanel,
                    palette,
                    false,
                ),
                palette,
            ),
            crate::components::surface::divider(palette),
            body,
            crate::components::surface::divider(palette),
            footer_actions(&state, palette),
        ]
        .spacing(0),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface)),
        text_color: Some(palette.text),
        ..container::Style::default()
    })
    .into()
}

fn footer_actions<'a>(state: &AccountSetupViewState<'a>, palette: Palette) -> Element<'a, Message> {
    let mut left_actions = row![].spacing(6).align_y(Alignment::Center);
    if let Some(account_id) = state.editing_account_id {
        if let Some(enabled) = state.editing_account_enabled {
            left_actions = left_actions.push(crate::components::action_bar::button_ghost(
                if enabled { "Disable" } else { "Enable" },
                Message::ToggleAccountEnabled(account_id.clone(), !enabled),
                palette,
            ));
        }
        left_actions = left_actions.push(crate::components::action_bar::button_danger_ghost(
            "Remove…",
            Message::RequestDeleteAccount,
            palette,
        ));
    }

    container(
        row![
            left_actions,
            iced::widget::horizontal_space(),
            crate::components::action_bar::button_secondary(
                "Test Connection",
                Message::TestAccountConnection,
                palette,
            ),
            crate::components::action_bar::button_primary("Save", Message::SaveAccount, palette),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([10, 14])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.sidebar_bg)),
        ..container::Style::default()
    })
    .into()
}

fn delete_account_confirmation<'a>(
    email: &'a str,
    account_id: AccountId,
    palette: Palette,
) -> Element<'a, Message> {
    container(
        column![
            text(format!("Remove {email} from Courier?"))
                .size(13)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(palette.danger),
            text("This removes the account configuration and local mailbox cache from Courier. Server mail is untouched.")
                .size(12)
                .color(palette.text),
            row![
                iced::widget::horizontal_space(),
                crate::components::action_bar::button_secondary(
                    "Cancel",
                    Message::CancelDeleteAccount,
                    palette,
                ),
                crate::components::action_bar::button_danger_solid(
                    "Remove Account",
                    Message::ConfirmDeleteAccount(account_id),
                    palette,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8),
    )
    .padding(12)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.danger_bg)),
        border: Border {
            width: 1.0,
            radius: crate::theme::RADIUS_MD.into(),
            color: palette.danger,
        },
        ..container::Style::default()
    })
    .into()
}

fn provider_summary<'a>(
    state: &AccountSetupViewState<'a>,
    palette: Palette,
) -> Element<'a, Message> {
    row![
        crate::components::badge::role(
            if state.smart_config_active {
                "AUTO"
            } else {
                "IMAP"
            },
            palette,
        ),
        column![
            text(state.provider_label)
                .size(13)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(palette.text),
            text(if state.smart_config_active {
                "Official IMAP and SMTP settings are configured automatically."
            } else {
                "Enter your mail provider's IMAP and SMTP server details."
            })
            .size(11)
            .color(palette.text_muted),
        ]
        .spacing(2)
        .width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .padding([10, 14])
    .into()
}

fn manual_config_toggle<'a>(manual_config: bool, palette: Palette) -> Element<'a, Message> {
    container(
        checkbox("Show advanced server settings", manual_config)
            .on_toggle(Message::AccountManualConfigToggled)
            .text_size(12)
            .size(15),
    )
    .padding([4, 14])
    .width(Length::Fill)
    .style(move |_| container::Style {
        text_color: Some(palette.text_muted),
        ..container::Style::default()
    })
    .into()
}

fn auth_mode_selector<'a>(current: &AuthType, palette: Palette) -> Element<'a, Message> {
    let app_password_active = matches!(current, AuthType::Password);
    let password_btn = if app_password_active {
        crate::components::action_bar::button_primary(
            "App Password",
            Message::AccountAuthTypeChanged(AuthType::Password),
            palette,
        )
    } else {
        crate::components::action_bar::button_secondary(
            "App Password",
            Message::AccountAuthTypeChanged(AuthType::Password),
            palette,
        )
    };
    let oauth_btn = if !app_password_active {
        crate::components::action_bar::button_primary(
            "OAuth2 (BYOC)",
            Message::AccountAuthTypeChanged(AuthType::OAuth2),
            palette,
        )
    } else {
        crate::components::action_bar::button_secondary(
            "OAuth2 (BYOC)",
            Message::AccountAuthTypeChanged(AuthType::OAuth2),
            palette,
        )
    };

    row![
        text("Auth")
            .size(12)
            .color(palette.text_muted)
            .width(Length::Fixed(72.0)),
        password_btn,
        oauth_btn,
    ]
    .spacing(8)
    .padding([6, 12])
    .align_y(Alignment::Center)
    .into()
}

fn automatic_config_notice<'a>(
    state: &AccountSetupViewState<'a>,
    palette: Palette,
) -> Element<'a, Message> {
    let message = format!(
        "Using {} defaults: IMAP {}:{}, SMTP {}:{}.",
        state.provider_label, state.imap_host, state.imap_port, state.smtp_host, state.smtp_port
    );
    crate::components::notice::inline(
        crate::components::notice::NoticeKind::Info,
        message,
        palette,
    )
}

fn connection_status_view<'a>(
    connection_status: &'a str,
    palette: Palette,
) -> Element<'a, Message> {
    let lower = connection_status.to_ascii_lowercase();
    let kind = if lower.contains("incorrect")
        || lower.contains("unable")
        || lower.contains("failed")
        || lower.contains("cannot")
        || lower.contains("enter a valid")
    {
        crate::components::notice::NoticeKind::Error
    } else if lower.contains("verified") || lower.contains("ready") {
        crate::components::notice::NoticeKind::Success
    } else {
        crate::components::notice::NoticeKind::Info
    };

    crate::components::notice::inline(kind, connection_status, palette)
}

fn identities_view<'a>(
    identities: &'a [IdentitySummary],
    editing_account_id: Option<&'a AccountId>,
    identity_name: &'a str,
    identity_email: &'a str,
    pending_delete_identity: Option<&'a IdentityId>,
    palette: Palette,
) -> Element<'a, Message> {
    let Some(account_id) = editing_account_id else {
        return container(
            column![
                crate::components::list::section_label("SENDING IDENTITIES", palette),
                container(
                    text("Save this account first to configure additional sending aliases.")
                        .size(12)
                        .color(palette.text_muted)
                )
                .padding([2, 8]),
            ]
            .spacing(2),
        )
        .padding([4, 6])
        .into();
    };

    let mut content = column![
        row![
            crate::components::list::section_label("SENDING IDENTITIES", palette),
            iced::widget::horizontal_space(),
            crate::components::action_bar::button_secondary(
                "Add Identity",
                Message::SaveIdentity,
                palette,
            ),
        ]
        .padding([0, 8])
        .align_y(Alignment::Center),
        crate::components::form::labeled_input(
            "Name",
            "Display name",
            identity_name,
            Message::IdentityNameChanged,
            palette,
        ),
        crate::components::form::labeled_input(
            "Email",
            "alias@example.com",
            identity_email,
            Message::IdentityEmailChanged,
            palette,
        ),
    ]
    .spacing(2);

    let mut found = false;
    for identity in identities
        .iter()
        .filter(|identity| identity.account_id == *account_id)
    {
        found = true;
        let confirming = pending_delete_identity == Some(&identity.id);
        content = content.push(identity_row(identity, confirming, palette));
    }

    if !found {
        content = content.push(
            container(
                text("No extra aliases configured for this account.")
                    .size(12)
                    .color(palette.text_muted),
            )
            .padding([4, 14]),
        );
    }

    content.into()
}

fn identity_row<'a>(
    identity: &'a IdentitySummary,
    confirming: bool,
    palette: Palette,
) -> Element<'a, Message> {
    let actions = if confirming {
        row![
            crate::components::action_bar::button_ghost(
                "Cancel",
                Message::CancelDeleteIdentity,
                palette,
            ),
            crate::components::action_bar::button_danger_solid(
                "Remove",
                Message::ConfirmDeleteIdentity(identity.id.clone()),
                palette,
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
    } else {
        row![crate::components::action_bar::button_danger_ghost(
            "Remove",
            Message::RequestDeleteIdentity(identity.id.clone()),
            palette,
        )]
    };

    container(
        row![
            crate::components::badge::role("ALIAS", palette),
            column![
                text(&identity.name).size(13).color(palette.text),
                text(&identity.email).size(11).color(palette.text_muted),
            ]
            .spacing(1)
            .width(Length::Fill),
            actions,
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([4, 14])
    .width(Length::Fill)
    .into()
}

fn trusted_senders_view<'a>(senders: &[String], palette: Palette) -> Element<'a, Message> {
    let mut content = column![crate::components::list::section_label(
        "TRUSTED REMOTE-IMAGE SENDERS",
        palette,
    )]
    .spacing(4)
    .padding([0, 6]);

    for sender in senders {
        content = content.push(
            container(
                row![
                    text(sender.clone())
                        .size(12)
                        .color(palette.text)
                        .width(Length::Fill),
                    crate::components::action_bar::button_ghost(
                        "Revoke",
                        Message::SetSenderTrusted(sender.clone(), false),
                        palette,
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([2, 8]),
        );
    }

    content.into()
}
