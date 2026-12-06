// Compiled in the disposable test profile; records launches and speaks only ACP setup.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Web.Script.Serialization;

public static class AgentAccessFixture {
    static readonly JavaScriptSerializer Json = new JavaScriptSerializer();
    public static void Main(string[] args) {
        var dir = Environment.GetEnvironmentVariable("PHOENIX_ACCESS_TRACE");
        if (String.IsNullOrEmpty(dir)) return;
        var id = Process.GetCurrentProcess().Id.ToString();
        var record = Path.Combine(dir, id);
        File.WriteAllText(record + ".tmp", Json.Serialize(args));
        File.Move(record + ".tmp", record + ".json");
        if (Array.IndexOf(args, "acp") < 0) return;
        string line;
        while ((line = Console.ReadLine()) != null) {
            var frame = Json.Deserialize<Dictionary<string,object>>(line);
            if (!frame.ContainsKey("id") || !frame.ContainsKey("method")) continue;
            object result;
            switch (frame["method"] as string) {
                case "initialize": result = new { protocolVersion = 1, agentCapabilities = new {}, authMethods = new object[0] }; break;
                case "session/new": result = new { sessionId = id }; break;
                default: Console.WriteLine(Json.Serialize(new {jsonrpc = "2.0", id = frame["id"], error = new {code = -32601, message = "Unsupported by offline fixture"}})); continue;
            }
            Console.WriteLine(Json.Serialize(new { jsonrpc = "2.0", id = frame["id"], result }));
            if ((string)frame["method"] == "session/new") File.WriteAllText(record + ".ready", "");
        }
    }
}
