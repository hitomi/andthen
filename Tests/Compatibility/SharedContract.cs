using System.Text.Json;
using AndThen.Core;
using Xunit;

namespace Core.Tests;

// Compile in the independent .NET prototype's Core.Tests project. No shared DB.
public sealed class SharedContract
{
    static T Load<T>(string file)
    {
        var folder = Environment.GetEnvironmentVariable("ANDTHEN_FIXTURES")
            ?? throw new InvalidOperationException("Set ANDTHEN_FIXTURES to AndThenCoreTests/Fixtures");
        return JsonSerializer.Deserialize<T>(File.ReadAllBytes(Path.Combine(folder, file)), JsonSerializerOptions.Web)!;
    }

    record Parameter(string Key, string Kind, string[]? Options, string? DefaultValue, string Value,
                     string? Expected, string? Error, string? WindowsError);

    [Fact]
    public void ParameterValues()
    {
        var samples = Load<Parameter[]>("parameters.json");
        Assert.NotEmpty(samples);
        foreach (var sample in samples)
        {
            var field = new Field(sample.Key, sample.Key, Enum.Parse<FieldType>(sample.Kind, true),
                                  sample.DefaultValue ?? "", sample.Options ?? []);
            var tool = new Tool(Guid.NewGuid(), "test", true, "return input", [field]);
            var error = sample.WindowsError ?? sample.Error;
            if (error == "invalidKey")
            {
                Assert.Throws<ArgumentException>(tool.Validate);
                continue;
            }
            tool.Validate();
            if (error != null)
            {
                Assert.Contains(error, new[] { "invalidChoice", "invalidToggle", "required" });
                Assert.Throws<ArgumentException>(() => field.Value(sample.Value));
                continue;
            }
            var value = field.Value(sample.Value);
            Assert.Equal(sample.Expected, value is bool flag ? (flag ? "true" : "false") : (string)value);
        }
    }

    record Copy(string App, string Url);
    record History(string Query, int Count, int RepeatIndex, Copy[] Events,
                   string BeforeRefresh, string[] RemainingAfterRefresh);

    [Fact]
    public void RepeatAndClear()
    {
        var h = Load<History>("history.json");
        var folder = Directory.CreateTempSubdirectory("AndThenContract-");
        try
        {
            using var db = new Library(folder.FullName);
            Entry Add(int i, Copy e) => db.Add(Kind.Text, h.Query + i, e.App, e.Url);
            var items = Enumerable.Range(0, h.Count).Select(i => Add(i, h.Events.First())).ToList();
            db.Add(Kind.Note, h.Query + " note");
            db.Add(Kind.Text, "other");
            var filter = new Filter(Search: h.Query, ClipboardOnly: true);
            var pending = db.Scope(filter);
            Assert.Equal(h.Count, pending.Count);
            var old = items[h.RepeatIndex];
            foreach (var e in h.Events.Skip(1))
            {
                var changed = Add(h.RepeatIndex, e);
                Assert.Equal(old.Id, changed.Id);
                Assert.Equal(old.Created, changed.Created);
                Assert.Equal(old.Id, db.Find(new()).First().Id);
                var latest = db.History(old.Id).First();
                Assert.Equal((e.App, e.Url), (latest.Source, latest.Url));
            }
            Assert.Equal("conflict", h.BeforeRefresh);
            Assert.Throws<Conflict>(() => db.Delete(pending, filter));
            var current = db.Scope(filter);
            Assert.Equal(pending.Select(x => x.Id).Order(), current.Select(x => x.Id).Order());
            db.Delete(current, filter);
            Assert.Equal(h.RemainingAfterRefresh.Order(), db.Find(new()).Select(x => x.Body).Order());
        }
        finally { folder.Delete(true); }
    }
}
