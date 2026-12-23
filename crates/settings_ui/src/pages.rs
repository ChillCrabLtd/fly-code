mod external_agents_page;
mod mcp_servers_page;

pub(crate) use external_agents_page::{
    CustomAgentForm, render_add_agent_popover, render_external_agents_page,
};
#[cfg(test)]
pub(crate) use mcp_servers_page::mcp_server_timeout_item;
pub(crate) use mcp_servers_page::{
    McpServerForm, render_add_server_popover, render_mcp_servers_page,
};
