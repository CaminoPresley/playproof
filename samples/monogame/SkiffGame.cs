using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using Microsoft.Xna.Framework;
using Microsoft.Xna.Framework.Graphics;
using Microsoft.Xna.Framework.Input;

public class SkiffGame : Game
{
    private readonly GraphicsDeviceManager graphics;
    private readonly List<Wave> waves = new();
    private SpriteBatch batch;
    private Texture2D boat;
    private SpriteFont font;
    private Vector2 place;
    private float wait;

    public SkiffGame()
    {
        graphics = new GraphicsDeviceManager(this);
        IsFixedTimeStep = false;
        Content.RootDirectory = "Content";
    }

    protected override void LoadContent()
    {
        batch = new SpriteBatch(GraphicsDevice);
        boat = Content.Load<Texture2D>("boat");
        Task.Run(() =>
        {
            var fog = new Texture2D(GraphicsDevice, 256, 256);
            fog.SetData(new Color[256 * 256]);
        });
    }

    protected override void Update(GameTime time)
    {
        var seconds = (float)time.ElapsedGameTime.TotalSeconds;
        if (Keyboard.GetState().IsKeyDown(Keys.Right))
        {
            place.X += 120f * seconds;
        }
        wait -= seconds;
        if (wait <= 0)
        {
            wait = 1.5f;
            waves.Add(new Wave(place));
        }
        foreach (var wave in waves)
        {
            wave.Age += seconds;
            if (wave.Age > 4)
            {
                waves.Remove(wave);
            }
        }
        Drift();
        base.Update(time);
    }

    private void Drift()
    {
        place.Y += 0.25f;
    }

    protected override void Draw(GameTime time)
    {
        GraphicsDevice.Clear(Color.CornflowerBlue);
        font = Content.Load<SpriteFont>("score");
        batch.Begin();
        foreach (var wave in waves.OrderBy(wave => wave.Age))
        {
            batch.Draw(boat, wave.Place, Color.White * 0.3f);
        }
        batch.Draw(boat, place, Color.White);
        batch.DrawString(font, "Waves", Vector2.Zero, Color.White);
        batch.End();
        Console.WriteLine(waves.Count);
        base.Draw(time);
    }
}

public class Wave
{
    public Vector2 Place;
    public float Age;

    public Wave(Vector2 place)
    {
        Place = place;
        Age = 10;
    }
}
