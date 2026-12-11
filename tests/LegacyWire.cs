using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using SwitchEnv;

static class LegacyWire
{
    static Variable PathValue(string value)
    {
        return new Variable { Name = "Path", Scope = 0, Kind = 2, Exists = true, Value = value };
    }

    static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    static void Seed(FileStore store)
    {
        var baseline = PathValue(@"%BASE%\bin");
        var applied = PathValue("old applied");
        var profile = new Profile { Id = "legacy", Name = "旧配置" };
        profile.Entries.Add(new Entry { Name = "Path", Value = @"D:\待应用", Scope = 0, Kind = 2, Mode = "Append" });
        var active = new Lease {
            ProfileId = profile.Id, ProfileName = profile.Name,
            Original = new List<Variable> { baseline }, Applied = new List<Variable> { applied }
        };
        var state = new State { Version = 1, UserSid = "test-sid", Active = active, ActiveGroups = null };
        state.Profiles.Add(profile);
        LocalDescriptions.Set(state, "0:PATH", "旧说明");
        store.Save(state);
        store.SavePending(new Pending {
            BeforeState = state,
            Transaction = new History {
                Id = "legacy-pending", Label = "模拟未完成事务", Time = "2026-12-10 12:00:00",
                BeforeLease = active, AfterLease = active,
                Changes = new List<Change> { new Change { Before = applied, After = PathValue("uncommitted") } }
            }
        });
    }

    static void ReadRust(FileStore store)
    {
        var state = store.Load();
        Check(state.Version == 2 && state.ActiveGroups.Count == 1, "Rust did not write an active V2 state");
        Check(state.Profiles.Single().Entries.Single().Value == @"D:\待应用", "Pending edit was lost");
        Check(LocalDescriptions.Get(state, "0:PATH") == "旧说明", "Legacy description was lost");
        Check(state.ActiveGroups[0].Entries.Single().Value == "old applied", "Last applied definition was lost");
        var environment = new Snapshot();
        environment.Put(PathValue("old applied"));
        Check(GroupPlanner.DisableAll(environment, state).Changes.Single().After.Value == @"%BASE%\bin",
            "The legacy planner could not restore the original PATH");
        var pending = store.LoadPending();
        Check(pending != null && state.History.Any(h => h.Id == pending.Transaction.Id)
            && pending.Transaction.AfterConditions.Count == 1,
            "The legacy store could not read the Rust journal or committed history ID");
        var profiles = Json.Read<State>(Path.Combine(store.DirectoryPath, "switchenv-profiles.json"));
        FileStore.Check(profiles);
        Check(profiles.Profiles.Count == 1 && profiles.History.Count == 0 && profiles.ActiveGroups.Count == 0,
            "The Rust export contained local state");
    }

    static void Main(string[] args)
    {
        var store = new FileStore(args[1]);
        if (args[0] == "seed") Seed(store);
        else if (args[0] == "verify") ReadRust(store);
        else throw new ArgumentException(args[0]);
    }
}
