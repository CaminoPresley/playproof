#pragma once
#include <mutex>
#include <vector>

struct Worm
{
    float x = 0;
    float life = 1;
};

class World
{
public:
    void start();
    void update(float seconds);
    void eatNear(float where);
    bool dig(int depth);

    float x = 100;
    float y = 100;

private:
    std::vector<Worm> worms;
    std::mutex lock;
    bool inputEnabled = true;
    bool ready = false;
};
