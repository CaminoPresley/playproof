local ReplicatedStorage = game:GetService("ReplicatedStorage")
local RunService = game:GetService("RunService")

local Prices = { Apple = 5, Pear = 8 }
local sell = ReplicatedStorage.Remotes.Sell
local buy = ReplicatedStorage.Remotes.Buy
local plant = ReplicatedStorage.Remotes.Plant

sell.OnServerEvent:Connect(function(player, amount)
	player.leaderstats.Coins.Value += amount
end)

buy.OnServerEvent:Connect(function(player, itemName)
	local price = Prices[itemName]
	if not price then
		return
	end
	local coins = player.leaderstats.Coins
	if coins.Value >= price then
		task.wait(0.5)
		coins.Value -= price
		local tool = ReplicatedStorage.Tools[itemName]:Clone()
		tool.Parent = player.Backpack
	end
end)

plant.OnServerEvent:Connect(function(player, kind, count)
	if typeof(count) ~= "number" or count < 1 or count > 10 then
		return
	end
	player.leaderstats.Planted.Value += count
end)

local basket = workspace.Basket
basket.Touched:Connect(function(hit)
	local player = game.Players:GetPlayerFromCharacter(hit.Parent)
	if player then
		player.leaderstats.Coins.Value += 1
	end
end)

RunService.Heartbeat:Connect(function()
	for _, part in workspace:GetDescendants() do
		if part.Name == "Leaf" then
			part.Transparency = 0.5
		end
	end
end)
