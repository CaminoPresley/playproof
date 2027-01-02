local enemies = require("enemies")

local ship = { x = 400, y = 500, speed = 220, angle = 0 }
local stars = {}
local paused = false

function love.load()
  ship.image = love.graphics.newImage("ship.png")
  for _ = 1, 80 do
    table.insert(stars, { x = love.math.random(800), y = love.math.random(600) })
  end
end

function love.update(dt)
  if paused then
    return
  end
  if love.keyboard.isDown("left") then
    ship.x = ship.x - ship.speed * dt
  elseif love.keyboard.isDown("right") then
    ship.x = ship.x + ship.speed * dt
  end
  for _, star in ipairs(stars) do
    star.y = star.y + 40 * dt
  end
  enemies.update()
end

function love.draw()
  local font = love.graphics.newFont(18)
  love.graphics.setFont(font)
  love.graphics.print("Enemies: " .. enemies.count(), 10, 10)
  love.graphics.draw(ship.image, ship.x, ship.y, ship.angle)
  for _, star in ipairs(stars) do
    love.graphics.points(star.x, star.y)
  end
  print(love.timer.getFPS())
end

function love.keypressed(key)
  if key == "p" then
    paused = not paused
  elseif key == "space" then
    enemies.shoot(ship.x)
  end
end
