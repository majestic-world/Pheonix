import { join } from 'node:path';

// Use one environment for fixture setup, the IDE and every Git subprocess it starts.
export function gitEnvironment(profile, inherited = process.env) {
  const env = Object.fromEntries(Object.entries(inherited).filter(([key]) =>
    !/^(git_|home$|userprofile$|appdata$|localappdata$|xdg_config_home$)/i.test(key)));
  return Object.assign(env, {
    LOCALAPPDATA: profile, APPDATA: profile, HOME: profile, USERPROFILE: profile,
    XDG_CONFIG_HOME: profile, GIT_CONFIG_GLOBAL: join(profile, 'gitconfig'), GIT_CONFIG_NOSYSTEM: '1',
    GIT_CEILING_DIRECTORIES: profile,
  });
}
