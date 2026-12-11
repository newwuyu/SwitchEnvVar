using System;
using System.IO;
using System.Linq;
using System.Security.Principal;
using SwitchEnv;

static class LegacyGuest
{
    const string Probe = "SWITCHENV_CPUI_GUEST_PROBE";
    const string Base = "%SystemRoot%\\switchenv-baseline";
    const string Applied = "%SystemRoot%\\switchenv-applied";

    static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    static void Main(string[] args)
    {
        using (var identity = WindowsIdentity.GetCurrent())
        {
            Check(identity.Name.EndsWith("\\WDAGUtilityAccount", StringComparison.OrdinalIgnoreCase), "Windows Sandbox account required.");
            Check(WindowsEnvironment.IsAdministrator, "Run as administrator inside Windows Sandbox.");
            var executable = Path.GetFullPath(args[1]);
            var root = Path.Combine(Path.GetDirectoryName(executable), "data");
            var store = new FileStore(root);
            var environment = new WindowsEnvironment();
            var task = new WindowsStartup(executable, root);
            if (args[0] == "seed")
            {
                Check(!File.Exists(Path.Combine(root, "state.json")), "A fresh guest fixture is required.");
                Check(!environment.Read().Get(Probe, 0).Exists && !task.IsEnabled, "An existing guest fixture is present.");
                var state = new State { UserSid = identity.User.Value };
                var profile = new Profile { Name = "Sandbox migration probe" };
                foreach (int scope in new[] { 0, 1 })
                {
                    Check(!environment.Read().Get(Probe, scope).Exists, "The guest probe variable is already present.");
                    profile.Entries.Add(new Entry { Name = Probe, Value = Applied + scope, Scope = scope, Kind = 2, Mode = "Set" });
                }
                state.Profiles.Add(profile);
                store.Save(state);
                foreach (int scope in new[] { 0, 1 })
                    environment.Write(new Variable { Name = Probe, Value = Base + scope, Scope = scope, Kind = 2, Exists = true });
                new Engine(environment, store).Execute(GroupPlanner.SetEnabled(environment.Read(), state, profile, true), state);
                task.SetEnabled(true);
            }
            else
            {
                var state = store.Load();
                var active = args[0] == "active";
                var snapshot = environment.Read();
                Check(state.UserSid == identity.User.Value, "The data owner changed.");
                Check(state.Profiles.Single().Entries.Count == 2, "The legacy profile changed.");
                Check(state.ActiveGroups.Count == (active ? 1 : 0), "The active group state differs.");
                foreach (int scope in new[] { 0, 1 })
                {
                    Check(state.Profiles.Single().Entries.Single(e => e.Scope == scope).Value == Applied + scope, "The legacy profile value changed.");
                    var value = snapshot.Get(Probe, scope);
                    Check(value.Exists && value.Kind == 2 && value.Value == (active ? Applied : Base) + scope, "The raw registry value or type differs.");
                }
                Check(task.IsEnabled, "The legacy task contract could not recognise the task.");
                Check(store.LoadPending() == null, "A pending transaction was left behind.");
                Check(state.History.Count == Int32.Parse(args[2]), "The persisted history count differs.");
            }
        }
    }
}
