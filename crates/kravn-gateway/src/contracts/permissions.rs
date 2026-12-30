//! Roles y permisos. Espejo de `permissions.ts`.

/// El equipo que abre la consola de administración. Id y slug fijos: la puerta y el alta inicial tienen que
/// hablar del mismo equipo en cualquier base.
pub const PLATFORM_ADMIN_TEAM_ID: &str = "team_platform_admins";
pub const PLATFORM_ADMIN_TEAM_SLUG: &str = "platform-administrators";
pub const PLATFORM_ADMIN_TEAM_NAME: &str = "Platform Administrator Team";

pub const ROLES: &[&str] = &["admin", "editor", "viewer"];

/// Permisos de cada rol, en formato `recurso.acción`. `*` es todo.
pub fn permissions_for_role(role: &str) -> &'static [&'static str] {
    match role {
        "admin" => &["*"],
        "editor" => &[
            "servers.read",
            "servers.write",
            "registry.read",
            "registry.write",
            "endpoints.read",
            "endpoints.write",
            "settings.read",
            "teams.read",
            "logs.read",
            "mcp.invoke",
            "a2a.invoke",
        ],
        "viewer" => &[
            "servers.read",
            "registry.read",
            "endpoints.read",
            "settings.read",
            "teams.read",
            "logs.read",
            "mcp.invoke",
            "a2a.invoke",
        ],
        _ => &[],
    }
}

/// ¿Los permisos dados alcanzan para el pedido? Acepta `*` y `recurso.*`.
pub fn permission_matches<S: AsRef<str>>(granted: &[S], required: &str) -> bool {
    let resource = required.split('.').next().unwrap_or_default();
    granted.iter().map(AsRef::as_ref).any(|g| {
        g == "*"
            || g == required
            || g.strip_suffix(".*")
                .is_some_and(|prefix| prefix == resource)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_admin_can_do_everything_and_an_unknown_role_nothing() {
        assert!(permission_matches(
            permissions_for_role("admin"),
            "settings.write"
        ));
        assert!(permissions_for_role("otro").is_empty());
        assert!(!permission_matches(
            permissions_for_role("otro"),
            "settings.read"
        ));
    }

    #[test]
    fn an_editor_writes_servers_but_not_settings() {
        let editor = permissions_for_role("editor");
        assert!(permission_matches(editor, "servers.write"));
        assert!(!permission_matches(editor, "servers.delete"));
        assert!(!permission_matches(editor, "settings.write"));
    }

    #[test]
    fn a_viewer_only_reads_and_invokes() {
        let viewer = permissions_for_role("viewer");
        assert!(permission_matches(viewer, "mcp.invoke"));
        assert!(!permission_matches(viewer, "servers.write"));
        assert!(!permission_matches(viewer, "users.read"));
    }

    #[test]
    fn a_resource_wildcard_covers_only_that_resource() {
        assert!(permission_matches(&["servers.*"], "servers.delete"));
        assert!(!permission_matches(&["servers.*"], "settings.read"));
        assert!(!permission_matches(&["server.*"], "servers.read"));
    }
}
