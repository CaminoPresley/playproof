local enemies = {}
local list = {}
local score = 0

function enemies.add(x)
  table.insert(list, { x = x, y = 0, health = 2 })
end

function enemies.update()
  for _, enemy in ipairs(list) do
    enemy.y = enemy.y + 2
  end
  for index, enemy in ipairs(list) do
    if enemy.y > 600 then
      table.remove(list, index)
    end
  end
end

function enemies.shoot(x)
  for index = #list, 1, -1 do
    if math.abs(list[index].x - x) < 10 then
      table.remove(list, index)
      score = score + 1
    end
  end
end

function enemies.load_game(save)
  score = save.score
  for _, enemy in ipairs(save.enemies) do
    table.insert(list, enemy)
  end
end

function enemies.count()
  return #list + 1
end

return enemies
