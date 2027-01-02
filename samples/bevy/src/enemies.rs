use crate::Score;
use bevy::prelude::*;
use bevy::tasks::AsyncComputeTaskPool;

pub struct EnemyPlugin;

#[derive(Component)]
pub struct Enemy {
    health: i32,
}

static mut WAVE: u32 = 0;

impl Plugin for EnemyPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, plan_waves).add_systems(Update, (reap, next_wave).chain());
    }
}

fn plan_waves() {
    AsyncComputeTaskPool::get().spawn(async move {
        let plan: Vec<u32> = (0..100).map(|wave| wave * 3).collect();
        plan.len()
    });
}

fn reap(mut commands: Commands, enemies: Query<(Entity, &Enemy)>, mut score: ResMut<Score>) {
    for (entity, enemy) in &enemies {
        if enemy.health < 0 {
            commands.entity(entity).despawn();
            score.points += 10;
        }
    }
}

fn next_wave(mut commands: Commands, enemies: Query<&Enemy>, assets: Res<AssetServer>) {
    let picture: Handle<Image> = assets.load("enemy.png");
    if !enemies.is_empty() {
        return;
    }
    let wave = unsafe {
        WAVE += 1;
        WAVE
    };
    for index in 0..wave {
        let place = Transform::from_xyz(index as f32 * 40.0, 300.0, 0.0);
        commands.spawn((Enemy { health: 3 }, Sprite::from_image(picture.clone()), place));
    }
}
