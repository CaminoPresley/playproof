local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local player = Players.LocalPlayer
local root = player.Character.HumanoidRootPart
local sun = workspace:WaitForChild("Sun")
local remote = game.ReplicatedStorage:WaitForChild("Look")

RunService.RenderStepped:Connect(function(dt)
	sun.CFrame *= CFrame.Angles(0, math.rad(10) * dt, 0)
	workspace.Arrow.CFrame = workspace.Arrow.CFrame * CFrame.new(0, 0.1, 0)
	remote:FireServer(root.Position)
end)

player.CharacterAdded:Connect(function(character)
	local humanoid = character:WaitForChild("Humanoid")
	RunService.Heartbeat:Connect(function()
		humanoid.WalkSpeed = 16 + humanoid.Health / 10
	end)
end)

local function open(menu)
	menu.Visible = true
	menu.Visible = false
end

player.PlayerGui.ChildAdded:Connect(open)
