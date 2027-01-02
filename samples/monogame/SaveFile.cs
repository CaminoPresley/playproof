using System.IO;
using System.Text.Json;
using System.Threading.Tasks;

public class SaveFile
{
    public int Best { get; set; }

    public static async Task<SaveFile> ReadAsync(string path)
    {
        if (!File.Exists(path))
        {
            return new SaveFile();
        }
        var text = await File.ReadAllTextAsync(path);
        return JsonSerializer.Deserialize<SaveFile>(text);
    }

    public static SaveFile Read(string path)
    {
        return ReadAsync(path).Result;
    }

    public async Task WriteAsync(string path)
    {
        await File.WriteAllTextAsync(path, JsonSerializer.Serialize(this));
    }

    public void OnExit(string path)
    {
        WriteAsync(path);
    }
}
