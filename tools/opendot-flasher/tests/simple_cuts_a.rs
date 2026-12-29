mod simple_common;

use simple_common::cuts::{Write, goes_back, goes_on};
use simple_common::{Cut, Phase};

fn access() -> Write {
    Write {
        phase: Phase::Access,
        next: Phase::Provision,
        command: "flash access /",
        tear: "access",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_access_goes_on() {
    goes_on(access(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_access_goes_on() {
    goes_on(access(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_access_goes_back() {
    goes_back(access(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_access_goes_back() {
    goes_back(access(), Cut::Power);
}

fn provision() -> Write {
    Write {
        phase: Phase::Provision,
        next: Phase::Baseline,
        command: "flash provision",
        tear: "provision",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_provision_goes_on() {
    goes_on(provision(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_provision_goes_on() {
    goes_on(provision(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_provision_goes_back() {
    goes_back(provision(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_provision_goes_back() {
    goes_back(provision(), Cut::Power);
}

fn system_b() -> Write {
    Write {
        phase: Phase::SystemB,
        next: Phase::BootB,
        command: "flash write system_b",
        tear: "system_b",
    }
}

#[test]
fn a_cable_cut_in_the_write_of_system_b_goes_on() {
    goes_on(system_b(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_system_b_goes_on() {
    goes_on(system_b(), Cut::Power);
}

#[test]
fn a_cable_cut_in_the_write_of_system_b_goes_back() {
    goes_back(system_b(), Cut::Cable);
}

#[test]
fn a_power_cut_in_the_write_of_system_b_goes_back() {
    goes_back(system_b(), Cut::Power);
}
