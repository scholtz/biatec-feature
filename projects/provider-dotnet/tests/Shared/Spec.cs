namespace TestEdge;

/// <summary>The files of the specification, which <c>node scripts/fetch-conformance.mjs</c> downloads.</summary>
public static class Specification
{
    public static string Read(string path)
    {
        for (var directory = new DirectoryInfo(AppContext.BaseDirectory); directory is not null; directory = directory.Parent)
        {
            var file = Path.Combine(directory.FullName, ".conformance", "openfeature", "assets", path);
            if (File.Exists(file)) return File.ReadAllText(file);
        }

        throw new FileNotFoundException("the specification is missing, run: node scripts/fetch-conformance.mjs", path);
    }
}
