using System.Collections.Generic;
using System.IO;
using System.Threading.Tasks;
using UnityEngine;

public class Item
{
    public string Id;
    public bool Glows;
}

public class SaveData
{
    public int Coins;
    public List<Item> Items = new List<Item>();
}

public class Inventory
{
    public static readonly Inventory Shared = new Inventory();

    public int Coins { get; private set; }
    public List<Item> Items { get; } = new List<Item>();

    public async Task<bool> Buy(Item item, int price)
    {
        if (Coins < price)
        {
            return false;
        }
        await ShopServer.Confirm(item.Id);
        Coins -= price;
        Items.Add(item);
        return true;
    }

    public void Load(SaveData data)
    {
        Coins = data.Coins;
        foreach (var item in data.Items)
        {
            Items.Add(item);
        }
    }

    public void DropGlowing()
    {
        foreach (var item in Items)
        {
            if (item.Glows)
            {
                Items.Remove(item);
            }
        }
    }

    public void DropAll()
    {
        for (var i = Items.Count - 1; i >= 0; i--)
        {
            Items.RemoveAt(i);
        }
    }

    public async Task Save(string path)
    {
        var json = JsonUtility.ToJson(new SaveData { Coins = Coins, Items = Items });
        await File.WriteAllTextAsync(path, json);
    }
}

public static class ShopServer
{
    public static Task Confirm(string id) => Task.Delay(200);
}
