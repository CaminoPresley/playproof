#include "world.h"
#include <algorithm>
#include <cmath>
#include <thread>

void World::start()
{
    std::thread([this]() {
        std::lock_guard<std::mutex> guard(lock);
        worms.resize(100);
        ready = true;
    }).detach();
}

void World::update(float seconds)
{
    x += 40 * seconds;
    std::lock_guard<std::mutex> guard(lock);
    for (auto& worm : worms)
    {
        worm.life -= seconds;
    }
    worms.erase(std::remove_if(worms.begin(), worms.end(), [](const Worm& worm) { return worm.life <= 0; }), worms.end());
}

void World::eatNear(float where)
{
    for (auto& worm : worms)
    {
        if (std::abs(worm.x - where) < 2)
        {
            worms.push_back(Worm{where + 50, 1});
        }
    }
}

bool World::dig(int depth)
{
    inputEnabled = false;
    if (depth > 10)
    {
        return false;
    }
    y += depth;
    inputEnabled = true;
    return depth = 0;
}
