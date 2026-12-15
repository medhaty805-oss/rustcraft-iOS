//! Health, game mode and movement modifiers of the local player.

use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_HEALTH: f32 = 20.0;
/// Falls faster than this (m/s) start to hurt.
pub const SAFE_FALL_SPEED: f32 = 13.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GameMode {
    #[default]
    Survival,
    /// Invulnerable, infinite blocks, breaking yields nothing.
    Creative,
}

impl GameMode {
    pub fn parse(text: &str) -> Option<GameMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "survival" | "s" | "0" => Some(GameMode::Survival),
            "creative" | "c" | "1" => Some(GameMode::Creative),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            GameMode::Survival => "survival",
            GameMode::Creative => "creative",
        }
    }
}

/// Local player stats. Mods can scale speed and jump height and set health.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct PlayerStats {
    pub health: f32,
    pub max_health: f32,
    pub speed_multiplier: f32,
    pub jump_multiplier: f32,
    pub mode: GameMode,
    /// Seconds since the last damage, for regeneration.
    pub since_damage: f32,
    pub deaths: u32,
}

impl Default for PlayerStats {
    fn default() -> Self {
        PlayerStats {
            health: DEFAULT_MAX_HEALTH,
            max_health: DEFAULT_MAX_HEALTH,
            speed_multiplier: 1.0,
            jump_multiplier: 1.0,
            mode: GameMode::Survival,
            since_damage: 0.0,
            deaths: 0,
        }
    }
}

impl PlayerStats {
    pub fn is_dead(&self) -> bool {
        self.health <= 0.0
    }

    /// Applies damage. Returns true if this killed the player.
    pub fn damage(&mut self, amount: f32) -> bool {
        if self.mode == GameMode::Creative || amount <= 0.0 || self.is_dead() {
            return false;
        }
        self.health = (self.health - amount).max(0.0);
        self.since_damage = 0.0;
        self.is_dead()
    }

    pub fn set_health(&mut self, health: f32) {
        self.health = health.clamp(0.0, self.max_health);
    }

    /// Slow regeneration after a few seconds without damage.
    pub fn tick(&mut self, dt: f32) {
        self.since_damage += dt;
        if !self.is_dead() && self.since_damage > 4.0 {
            self.health = (self.health + dt * 0.5).min(self.max_health);
        }
    }

    pub fn respawn(&mut self) {
        self.health = self.max_health;
        self.since_damage = 0.0;
        self.deaths += 1;
    }

    /// Damage from landing at `impact_speed` (positive, m/s).
    pub fn fall_damage(impact_speed: f32) -> f32 {
        ((impact_speed - SAFE_FALL_SPEED) * 0.6).max(0.0).floor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_and_death() {
        let mut s = PlayerStats::default();
        assert!(!s.damage(5.0));
        assert_eq!(s.health, 15.0);
        assert!(s.damage(100.0));
        assert!(s.is_dead());
        assert!(!s.damage(1.0), "already dead");
        s.respawn();
        assert_eq!(s.health, DEFAULT_MAX_HEALTH);
        assert_eq!(s.deaths, 1);
    }

    #[test]
    fn creative_is_invulnerable() {
        let mut s = PlayerStats {
            mode: GameMode::Creative,
            ..Default::default()
        };
        assert!(!s.damage(50.0));
        assert_eq!(s.health, DEFAULT_MAX_HEALTH);
    }

    #[test]
    fn regenerates_after_delay() {
        let mut s = PlayerStats::default();
        s.damage(10.0);
        s.tick(1.0);
        assert_eq!(s.health, 10.0);
        for _ in 0..10 {
            s.tick(1.0);
        }
        assert!(s.health > 10.0);
        s.set_health(99.0);
        assert_eq!(s.health, s.max_health);
    }

    #[test]
    fn fall_damage_curve_and_modes() {
        assert_eq!(PlayerStats::fall_damage(10.0), 0.0);
        assert!(PlayerStats::fall_damage(25.0) >= 7.0);
        assert_eq!(GameMode::parse("C"), Some(GameMode::Creative));
        assert_eq!(GameMode::parse("0"), Some(GameMode::Survival));
        assert_eq!(GameMode::parse("adventure"), None);
    }
}
