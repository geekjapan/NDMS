// SPDX-License-Identifier: AGPL-3.0-only

using System.Reflection;
using System.Text.Json;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Options;
using ModelContextProtocol;
using ModelContextProtocol.Server;
using Nota.Mcp;

var assembly = typeof(NotaMcpServer).Assembly;
var version = assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion;
var revision = version?.Split('+', 2).ElementAtOrDefault(1)
    ?? throw new InvalidOperationException("The Nota.Mcp build has no source revision");

if (args is ["editing", var library, var capture, var data])
{
    var editing = Editing.Observe(revision, library, capture, data);
    Console.WriteLine(JsonSerializer.Serialize(editing, McpJsonUtilities.DefaultOptions));
    return;
}
if (args.Length != 0)
    throw new ArgumentException("usage: PinnedCatalog [editing LIBRARY CAPTURE_JSON EMPTY_DATA_DIR]");

var services = new ServiceCollection();
services.AddMcpServer().WithToolsFromAssembly(assembly);
using var provider = services.BuildServiceProvider();
var tools = provider.GetRequiredService<IOptions<McpServerOptions>>().Value.ToolCollection
    ?? throw new InvalidOperationException("The MCP SDK did not discover tools");
NotaMcpServer.PublishSafety(tools);

Console.WriteLine(JsonSerializer.Serialize(new
{
    nota_revision = revision,
    tools = tools.Select(tool => tool.ProtocolTool).OrderBy(tool => tool.Name, StringComparer.Ordinal),
}, McpJsonUtilities.DefaultOptions));
