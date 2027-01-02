#include "raylib.h"
#include "world.h"
#include <chrono>
#include <thread>

int main()
{
    InitWindow(800, 450, "Mole");
    SetTargetFPS(60);
    Texture2D mole = LoadTexture("mole.png");
    World world;
    world.start();

    while (!WindowShouldClose())
    {
        world.update(GetFrameTime());

        Texture2D hole = LoadTexture("hole.png");
        BeginDrawing();
        ClearBackground(RAYWHITE);
        DrawTexture(hole, 20, 20, WHITE);
        DrawTexture(mole, (int)world.x, (int)world.y, WHITE);
        EndDrawing();

        printf("%f\n", world.x);
        std::this_thread::sleep_for(std::chrono::milliseconds(16));
    }

    UnloadTexture(mole);
    CloseWindow();
    return 0;
}
