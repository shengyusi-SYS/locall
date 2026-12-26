import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import type { BuildPhaseObject, PBXNativeTarget, XCBuildConfiguration } from 'xcode';

const require = createRequire(import.meta.url);
const xcode: typeof import('xcode') = require('xcode');
const xcodeRequire = createRequire(require.resolve('xcode/package.json'));
const plist = xcodeRequire('simple-plist');
const root = path.resolve(import.meta.dir, '../ios/App');
const projectPath = path.join(root, 'App.xcodeproj/project.pbxproj');
const minimumIosVersion = '15.5';
const projectVersion = JSON.parse(fs.readFileSync(path.resolve(import.meta.dir, '../../package.json'), 'utf8')).version;
assert(/^\d+\.\d+\.\d+$/.test(projectVersion), 'The root package version must be a three-part application version');
const checkOnly = process.argv.includes('--check');
const team = process.env.LOCALL_APPLE_TEAM_ID;
assert(process.argv.slice(2).every((argument) => argument === '--check'), 'Only --check is supported');
assert(!team || /^[A-Z0-9]{10}$/.test(team), 'LOCALL_APPLE_TEAM_ID must be a real ten-character Apple team ID');
const project = xcode.project(projectPath);
project.parseSync();
// Parsed pbxproj sections contain both object records and comment strings.
const objects = project.hash.project.objects as Record<string, Record<string, any>>;
type Target = { uuid: string; pbxNativeTarget: PBXNativeTarget };
type UrlType = { CFBundleURLName?: string; CFBundleURLSchemes?: string[] };
const unquote = (value: unknown) => typeof value === 'string' ? value.replace(/^"(.*)"$/, '$1') : value;
const entries = (section: Record<string, any> = {}) => Object.entries(section).filter(([key]) => !key.endsWith('_comment'));
function target(name: string): Target | undefined {
  const match = entries(objects.PBXNativeTarget).find(([, item]) => unquote(item.name) === name);
  return match ? { uuid: match[0], pbxNativeTarget: match[1] } : undefined;
}
function configs(item: Target): XCBuildConfiguration[] {
  return objects.XCConfigurationList[item.pbxNativeTarget.buildConfigurationList].buildConfigurations
    .map(({ value }: { value: string }) => objects.XCBuildConfiguration[value]);
}
const app = target('App');
assert(app, 'The existing App target is required');
const protectedPhases = app.pbxNativeTarget.buildPhases.filter(({ value }) =>
  objects.PBXShellScriptBuildPhase?.[value] || objects.PBXSourcesBuildPhase?.[value]);
const protectedSnapshot = JSON.stringify(protectedPhases.map(({ value }) =>
  objects.PBXShellScriptBuildPhase?.[value] ?? objects.PBXSourcesBuildPhase[value]));
// Keep the app's private group first, so its node key stays private.
const ownGroup = '$(AppIdentifierPrefix)$(PRODUCT_BUNDLE_IDENTIFIER)';
const extensionId = (appId: unknown) => `${unquote(appId)}.ShareExtension`;
const appEntitlements = { 'keychain-access-groups': [ownGroup, extensionId(ownGroup)] };
const extensionEntitlements = { 'keychain-access-groups': [ownGroup] };
const extensionInfo = {
  CFBundleDevelopmentRegion: 'en',
  CFBundleDisplayName: 'Locall',
  CFBundleExecutable: '$(EXECUTABLE_NAME)',
  CFBundleIdentifier: '$(PRODUCT_BUNDLE_IDENTIFIER)',
  CFBundleInfoDictionaryVersion: '6.0',
  CFBundleName: '$(PRODUCT_NAME)',
  CFBundlePackageType: 'XPC!',
  CFBundleShortVersionString: '$(MARKETING_VERSION)',
  CFBundleVersion: '$(CURRENT_PROJECT_VERSION)',
  NSExtension: {
    NSExtensionPointIdentifier: 'com.apple.share-services',
    NSExtensionPrincipalClass: '$(PRODUCT_MODULE_NAME).ShareViewController',
    NSExtensionAttributes: {
      NSExtensionActivationRule: {
        NSExtensionActivationSupportsText: true,
        NSExtensionActivationSupportsWebURLWithMaxCount: 1,
      },
    },
  },
};
const ats = {
  NSAllowsLocalNetworking: true,
  NSExceptionDomains: {
    '127.0.0.1': { NSExceptionAllowsInsecureHTTPLoads: true, NSIncludesSubdomains: false },
  },
};
const appInfoPath = path.join(root, 'App/Info.plist');
const appInfo = plist.readFileSync(appInfoPath);
const urlTypes = appInfo.CFBundleURLTypes ?? [];
const scheme = { CFBundleURLName: 'fun.eztools.locall.invite', CFBundleTypeRole: 'Viewer', CFBundleURLSchemes: ['locall'] };
const schemeIndex = urlTypes.findIndex((item: UrlType) => item.CFBundleURLName === scheme.CFBundleURLName || item.CFBundleURLSchemes?.includes('locall'));
if (!checkOnly) {
  if (schemeIndex === -1) urlTypes.push(scheme); else urlTypes[schemeIndex] = scheme;
  appInfo.CFBundleURLTypes = urlTypes;
  appInfo.NSCameraUsageDescription = 'Scan a QR code to pair devices.';
  appInfo.NSPhotoLibraryUsageDescription = 'Read a pairing QR code from a photo you choose.';
  appInfo.NSLocalNetworkUsageDescription = 'Find nearby devices to pair and connect to shared services.';
  // Apple permits individual IP exceptions on iOS 17+; no arbitrary-load exception is needed.
  appInfo.NSAppTransportSecurity = ats;
  appInfo.UIRequiredDeviceCapabilities = ['arm64'];
  plist.writeFileSync(appInfoPath, appInfo);
  plist.writeFileSync(path.join(root, 'App/App.entitlements'), appEntitlements);
  plist.writeFileSync(path.join(root, 'ShareExtension/ShareExtension.entitlements'), extensionEntitlements);
  plist.writeFileSync(path.join(root, 'ShareExtension/Info.plist'), extensionInfo);
}
let extension = target('ShareExtension');
if (!checkOnly) {
  // xcode's public addTarget API installs the product, app embed phase, and target dependency.
  objects.PBXTargetDependency ??= {};
  objects.PBXContainerItemProxy ??= {};
  extension ??= project.addTarget('ShareExtension', 'app_extension', 'ShareExtension', extensionId(configs(app)[0].buildSettings.PRODUCT_BUNDLE_IDENTIFIER));
  for (const [kind, name] of [['PBXSourcesBuildPhase', 'Sources'], ['PBXFrameworksBuildPhase', 'Frameworks'], ['PBXResourcesBuildPhase', 'Resources']]) {
    if (!extension.pbxNativeTarget.buildPhases.some(({ value }) => objects[kind]?.[value])) {
      project.addBuildPhase([], kind, name, extension.uuid);
    }
  }
  let groupId = project.findPBXGroupKey({ name: 'ShareExtension' });
  if (!groupId) {
    const group = project.addPbxGroup([], 'ShareExtension', 'ShareExtension');
    groupId = group.uuid;
    project.addToPbxGroup(groupId, project.getFirstProject().firstProject.mainGroup);
  }
  if (!project.hasFile('ShareViewController.swift')) {
    project.addSourceFile('ShareViewController.swift', { target: extension.uuid }, groupId);
  }
  for (const file of ['Info.plist', 'ShareExtension.entitlements']) {
    const group = objects.PBXGroup[groupId];
    if (file === 'Info.plist') {
      if (!project.hasFile('ShareExtension/Info.plist')) project.addFile('ShareExtension/Info.plist', groupId, { sourceTree: 'SOURCE_ROOT' });
    } else if (!group.children.some(({ value }: { value: string }) => unquote(objects.PBXFileReference[value]?.path) === file)) {
      project.addFile(file, groupId, { lastKnownFileType: 'text.plist.entitlements' });
    }
  }
  const appGroupId = project.findPBXGroupKey({ path: 'App' });
  project.addKnownRegion('"zh-Hans"');
  project.addResourceFile('InfoPlist.xcstrings', { target: app.uuid, lastKnownFileType: 'text.json.xcstrings' }, appGroupId);
  project.addResourceFile('Localizable.xcstrings', { target: extension.uuid, lastKnownFileType: 'text.json.xcstrings' }, groupId);
  if (!project.hasFile('App.entitlements')) project.addFile('App.entitlements', appGroupId, { lastKnownFileType: 'text.plist.entitlements' });
  const projectConfigurations = objects.XCConfigurationList[project.getFirstProject().firstProject.buildConfigurationList].buildConfigurations;
  for (const { value } of projectConfigurations) objects.XCBuildConfiguration[value].buildSettings.IPHONEOS_DEPLOYMENT_TARGET = minimumIosVersion;
  const podfilePath = path.join(root, 'Podfile');
  const podfile = fs.readFileSync(podfilePath, 'utf8');
  fs.writeFileSync(podfilePath, podfile.replace(/platform :ios, '[^']+'/, `platform :ios, '${minimumIosVersion}'`));
  for (const config of configs(app)) {
    config.buildSettings.IPHONEOS_DEPLOYMENT_TARGET = minimumIosVersion;
    config.buildSettings.MARKETING_VERSION = projectVersion;
    config.buildSettings.CODE_SIGN_ENTITLEMENTS = 'App/App.entitlements';
    config.buildSettings.CODE_SIGN_STYLE = 'Automatic';
    if (team) config.buildSettings.DEVELOPMENT_TEAM = team;
  }
  for (const config of configs(extension)) {
    const parentConfig: XCBuildConfiguration | undefined = configs(app).find((item) => unquote(item.name) === unquote(config.name));
    assert(parentConfig, `Missing App build configuration: ${config.name}`);
    const parent: XCBuildConfiguration["buildSettings"] = parentConfig.buildSettings;
    Object.assign(config.buildSettings, {
      APPLICATION_EXTENSION_API_ONLY: 'YES',
      CODE_SIGN_STYLE: 'Automatic',
      CODE_SIGN_ENTITLEMENTS: 'ShareExtension/ShareExtension.entitlements',
      CURRENT_PROJECT_VERSION: parent.CURRENT_PROJECT_VERSION,
      GENERATE_INFOPLIST_FILE: 'NO',
      INFOPLIST_FILE: 'ShareExtension/Info.plist',
      IPHONEOS_DEPLOYMENT_TARGET: parent.IPHONEOS_DEPLOYMENT_TARGET,
      MARKETING_VERSION: parent.MARKETING_VERSION,
      PRODUCT_BUNDLE_IDENTIFIER: extensionId(parent.PRODUCT_BUNDLE_IDENTIFIER),
      PRODUCT_NAME: '"$(TARGET_NAME)"',
      SKIP_INSTALL: 'YES',
      SWIFT_VERSION: '5.0',
      TARGETED_DEVICE_FAMILY: '"1,2"',
    });
    if (parent.DEVELOPMENT_TEAM) config.buildSettings.DEVELOPMENT_TEAM = parent.DEVELOPMENT_TEAM;
  }
  const projectAttributes = project.getFirstProject().firstProject.attributes as Record<string, any>;
  projectAttributes.TargetAttributes ??= {};
  for (const item of [app, extension]) {
    const attributes = projectAttributes.TargetAttributes[item.uuid] ??= {};
    attributes.ProvisioningStyle = 'Automatic';
    attributes.SystemCapabilities ??= {};
    attributes.SystemCapabilities['com.apple.Keychain'] = { enabled: 1 };
    if (team) attributes.DevelopmentTeam = team;
  }
  for (const phaseRef of app.pbxNativeTarget.buildPhases) {
    const phase = objects.PBXCopyFilesBuildPhase?.[phaseRef.value];
    if (!phase?.files.some(({ value }: { value: string }) => objects.PBXBuildFile[value]?.fileRef === extension!.pbxNativeTarget.productReference)) continue;
    phase.name = '"Embed App Extensions"';
    phase.dstSubfolderSpec = 13;
    phaseRef.comment = 'Embed App Extensions';
    objects.PBXCopyFilesBuildPhase[`${phaseRef.value}_comment`] = 'Embed App Extensions';
    for (const { value } of phase.files) {
      const file = objects.PBXBuildFile[value];
      if (file.fileRef === extension.pbxNativeTarget.productReference) file.settings = { ATTRIBUTES: ['CodeSignOnCopy', 'RemoveHeadersOnCopy'] };
    }
  }
  assert.equal(JSON.stringify(protectedPhases.map(({ value }) => objects.PBXShellScriptBuildPhase?.[value] ?? objects.PBXSourcesBuildPhase[value])), protectedSnapshot, 'Existing App sources and Rust/Pods phases must remain intact');
  for (const [, reference] of entries(objects.PBXFileReference)) {
    for (const key of Object.keys(reference)) if (reference[key] === 'undefined') delete reference[key];
    if (String(unquote(reference.path)).endsWith('.entitlements')) reference.lastKnownFileType = 'text.plist.entitlements';
  }
  fs.writeFileSync(projectPath, project.writeSync({ omitEmptyValues: true }));
}
assert(fs.readFileSync(path.join(root, 'Podfile'), 'utf8').includes(`platform :ios, '${minimumIosVersion}'`), 'Podfile must match the minimum iOS deployment target');
assert(extension, 'ShareExtension target is missing');
assert(project.hasFile('ShareExtension/Info.plist'), 'The extension Info.plist must be visible in the project');
assert.equal(unquote(extension.pbxNativeTarget.productType), 'com.apple.product-type.app-extension');
assert.equal(entries(objects.PBXNativeTarget).filter(([, item]) => unquote(item.name) === 'ShareExtension').length, 1);
assert(app.pbxNativeTarget.dependencies.some(({ value }) => objects.PBXTargetDependency[value]?.target === extension.uuid), 'App must depend on ShareExtension');
const embedPhases = app.pbxNativeTarget.buildPhases.map(({ value }) => objects.PBXCopyFilesBuildPhase?.[value]).filter(Boolean);
assert(embedPhases.some((phase: BuildPhaseObject) => Number(phase.dstSubfolderSpec) === 13 && phase.files.some(({ value }) => objects.PBXBuildFile[value]?.fileRef === extension!.pbxNativeTarget.productReference)), 'App must embed the extension in PlugIns');
for (const [item, file] of [[app, 'App/App.entitlements'], [extension, 'ShareExtension/ShareExtension.entitlements']] as const) {
  assert.deepEqual(plist.readFileSync(path.join(root, file)), item === app ? appEntitlements : extensionEntitlements);
  const attributes = project.getFirstProject().firstProject.attributes.TargetAttributes as Record<string, any>;
  assert.equal(attributes[item.uuid].SystemCapabilities['com.apple.Keychain'].enabled, 1);
  for (const config of configs(item)) {
    assert.equal(unquote(config.buildSettings.CODE_SIGN_ENTITLEMENTS), file);
    assert.equal(unquote(config.buildSettings.CODE_SIGN_STYLE), 'Automatic');
    assert.equal(unquote(String(config.buildSettings.MARKETING_VERSION)), projectVersion);
    assert.equal(unquote(String(config.buildSettings.IPHONEOS_DEPLOYMENT_TARGET)), minimumIosVersion);
    if (item === extension) {
      assert.equal(unquote(config.buildSettings.APPLICATION_EXTENSION_API_ONLY), 'YES');
      assert.equal(unquote(config.buildSettings.SKIP_INSTALL), 'YES');
      const parentConfig: XCBuildConfiguration | undefined = configs(app).find((entry) => unquote(entry.name) === unquote(config.name));
      assert(parentConfig, `Missing App build configuration: ${config.name}`);
      const parent: XCBuildConfiguration["buildSettings"] = parentConfig.buildSettings;
      assert.equal(unquote(config.buildSettings.PRODUCT_BUNDLE_IDENTIFIER), extensionId(parent.PRODUCT_BUNDLE_IDENTIFIER));
      assert.equal(String(config.buildSettings.CURRENT_PROJECT_VERSION), String(parent.CURRENT_PROJECT_VERSION));
      assert.equal(String(config.buildSettings.MARKETING_VERSION), String(parent.MARKETING_VERSION));
      if (parent.DEVELOPMENT_TEAM) assert.equal(config.buildSettings.DEVELOPMENT_TEAM, parent.DEVELOPMENT_TEAM);
    }
  }
}
const extensionSources = extension.pbxNativeTarget.buildPhases.map(({ value }) => objects.PBXSourcesBuildPhase?.[value]).filter(Boolean);
assert.equal(extensionSources.flatMap((phase: BuildPhaseObject) => phase.files).filter(({ value }) => unquote(objects.PBXFileReference[objects.PBXBuildFile[value]?.fileRef]?.path) === 'ShareViewController.swift').length, 1);
assert.deepEqual(plist.readFileSync(path.join(root, 'ShareExtension/Info.plist')), extensionInfo);
const savedInfo = plist.readFileSync(appInfoPath);
assert(savedInfo.CFBundleURLTypes.some((item: UrlType) => item.CFBundleURLSchemes?.includes('locall')));
assert(savedInfo.NSCameraUsageDescription && savedInfo.NSPhotoLibraryUsageDescription && savedInfo.NSLocalNetworkUsageDescription);
assert.deepEqual(savedInfo.NSAppTransportSecurity, ats);
assert.deepEqual(savedInfo.UIRequiredDeviceCapabilities, ['arm64']);
console.log(`iOS ShareExtension ${checkOnly ? 'configuration verified' : 'configured'} (no iOS build performed).`);
