use crate::Score;
use bevy::prelude::*;

pub struct ShipPlugin;

#[derive(Component)]
pub struct Ship {
    speed: f32,
}

#[derive(Component)]
struct Flame;

#[derive(Resource)]
struct HullMesh(Handle<Mesh>);

impl Plugin for ShipPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_ship)
            .add_systems(Update, (steer, spin_flame, aim, trail))
            .add_systems(FixedUpdate, dash);
    }
}

fn spawn_ship(mut commands: Commands, assets: Res<AssetServer>, meshes: Res<Assets<Mesh>>) {
    let hull: Handle<Mesh> = assets.load("ship.glb#Mesh0/Primitive0");
    let size = meshes.get(&hull).unwrap().count_vertices();
    info!("ship has {size} points");
    commands.insert_resource(HullMesh(hull));
    commands.spawn((Ship { speed: 200.0 }, Transform::default()));
}

fn steer(keys: Res<ButtonInput<KeyCode>>, time: Res<Time>, mut ships: Query<(&Ship, &mut Transform)>) {
    for (ship, mut place) in &mut ships {
        if keys.pressed(KeyCode::KeyA) {
            place.translation.x -= ship.speed * time.delta_secs();
        }
        if keys.pressed(KeyCode::KeyD) {
            place.translation.x += ship.speed * time.delta_secs();
        }
    }
}

fn spin_flame(mut flames: Query<&mut Transform, With<Flame>>) {
    for mut flame in &mut flames {
        flame.rotate_z(0.1);
    }
}

fn aim(ships: Query<&Transform, With<Ship>>, mut score: ResMut<Score>) {
    let ship = ships.single().unwrap();
    if ship.translation.y > 300.0 {
        score.combo = 1.0;
    }
}

fn trail(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, ships: Query<&Transform, With<Ship>>) {
    for ship in &ships {
        commands.spawn((Mesh2d(meshes.add(Circle::new(2.0))), *ship));
    }
}

fn dash(keys: Res<ButtonInput<KeyCode>>, mut ships: Query<&mut Transform, With<Ship>>) {
    if keys.just_pressed(KeyCode::Space) {
        for mut ship in &mut ships {
            ship.translation.y += 60.0;
        }
    }
}
