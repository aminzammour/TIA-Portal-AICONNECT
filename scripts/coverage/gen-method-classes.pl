#!/usr/bin/perl
# Generates the classified body of policy/method-classes.toml from a TSV of the inventory (id, type, name, kind).
# Usage: perl scripts/coverage/gen-method-classes.pl <inventory.tsv> <out.toml>  (TSV derived from coverage/raw/<v>.inventory.json)
use strict; use warnings;
my ($tsv, $out) = @ARGV;

# Members excluded by coverage/rules.toml never need a method class (they are not reachable).
sub excluded {
    my ($id, $type, $name) = @_;
    return 1 if $type =~ /^Siemens\.Engineering\.AddIn(\.|$)/;
    return 1 if $id =~ /\.(GetHashCode|ToString|GetType)$/ || $id =~ /\.Equals\(/;
    return 1 if $name eq 'GetObjectData' && $id =~ /SerializationInfo/;
    return 1 if $name =~ /^op_/;
    return 1 if $name eq '.ctor' && $type =~ /Exception$/;
    return 1 if $name eq 'Invoke' && $type =~ /^Siemens\.Engineering\.IEngineering/;
    return 1 if $name =~ /^(ShowInEditor|ShowHwEditor)$/;
    my $s = $type; $s =~ s/^Siemens\.Engineering\.//;
    return 1 if $s eq 'TiaPortal' && $name =~ /^(\.ctor|Dispose|ExclusiveAccess)$/;
    return 1 if $s =~ /^(TiaPortalProcess|TiaPortalSession)$/ && $name =~ /^(Dispose|Attach)$/;
    return 1 if $s eq 'AttachingEventArgs';
    return 1 if $s eq 'ExclusiveAccess' && $name =~ /^(Transaction|Dispose)$/;
    return 1 if $s eq 'Transaction';
    return 0;
}

# name -> [class, group]
my %N;
sub set { my ($c, $g, @n) = @_; $N{$_} = [$c, $g] for @n; }
set('R', 'R: attribute, composition and service reflection (IEngineeringObject/Composition/Association)',
    qw(GetAttribute GetAttributes GetAttributeInfos GetService GetServiceInfos GetComposition GetCompositionInfos GetCreationInfos GetInvocationInfos));
set('R', 'R: collection queries (compositions/associations)', qw(IndexOf Contains Any GetEnumerator Find FindType FindVersion FindInstances FindModuleTypes FindContainerTypes FindPlantViewNode Search));
set('R', 'R: capability probes (Can*/Is*) and validation without side effects',
    qw(CanPlugNew CanPlugMove CanPlugCopy CanCreate CanDelete IsMarkable IsProjectLocked IsUptoDate Validate SyntaxCheck CheckValidity CheckConsistency));
set('R', 'R: offline compare / update checks (no project change)', qw(CompareTo CompareToLibrary UpdateCheck));
set('R', 'R: other getters', qw(Get GetApplicableSafetySystemVersions GetAssignedDeviceFunctionRights GetAssignedSystemDeviceFunctionRights
    GetAvailableIPCExpansions GetCertificateTemplate GetChildStatus GetCrossReferences GetCurrentProcess GetDoubleLogDuration GetDoubleSegmentDuration
    GetFingerprints GetGlobalLibraryInfos GetIdentifier GetInvalidPasswordCharacters GetIoController GetLinkedTags GetLocalSessions GetLockOwner
    GetLockStateProvider GetMarkStateInfo GetMarkings GetNodeId GetPartnerPort GetPlugLocations GetPrmData GetProcess GetProcesses GetProjectServerGroups
    GetServerProjects GetStatus GetStringLogDuration GetStringSegmentDuration GetSupportedAuthenticationTypes GetSupportedExportFormats GetSupportedFileFormats
    GetTeamcenterCustomAttributes GetTypeIdentifierNormalized GetUserByName GetUserGroupByName GetValidEnumValues AvailableDevices EvaluationDevices));
set('R', 'R: export / generate to a file outside the project (project unchanged)',
    qw(Export ExportAsDocuments ExportToXlsx ExportProjectTexts ExportDataPoints ExportProDIAGInfo ExportInstanceTextsToXlsx ExportSupervisionsToXlsx
       GenerateSource SaveCamData SaveCamDataBinary SaveCamDataPointList SaveSource Generate Print));
set('W', 'W: create objects on the working copy',
    qw(Create CreateFrom CreateFB CreateInstanceDB CreateFromFile CreateFromDocuments CreateIoSystem CreateAndConnectToSubnet CreateWithItem
       CreateOfflineUmcUser CreateOfflineUmcUserGroup CreateLocalSession AddStandardOpcUaRole Add));
set('W', 'W: import into the working copy (overwrite handled by the policy layer)',
    qw(Import ImportFromDocuments ImportFromXlsx ImportInstanceTextsFromXlsx ImportProjectTexts ImportScreenGlobalElements ImportScreenOverview
       ImportSupervisionSettingsFromXlsx ImportSupervisionsFromXlsx ImportDataPoints LoadCamData LoadCamDataBinary LoadSource));
set('W', 'W: set attributes / values on the working copy',
    qw(SetAttribute SetAttributes Set SetName SetAliasName SetDefiningNamespace SetProjectRole SetRoleName SetPermission SetNodeIdAndConnection
       SetLogDuration SetSegmentDuration SetUserDefinedLogo SetPrmData SetHostName SetPort SetProtocol SetAsDefault));
set('W', 'W: hardware plug / connect / assign',
    qw(PlugNew PlugCopy PlugMove ConnectToSubnet ConnectToIoSystem ConnectToPort Connect AssignInterface AssignProcessImageToOrganizationBlock
       AssignDeviceFunctionRight ChangeType ChangeEvaluationDevice));
set('W', 'W: compile / generate on the working copy',
    qw(Compile GenerateBlocksFromSource GenerateBlocks GenerateGlobalFIOStatusBlock GenerateBaseId GenerateLoadable UpdateProgram UpdateModuleDescription ResizeScreen));
set('W', 'W: libraries (edit, release, update instances)', qw(Edit Release UpdateLibrary UpdateProject HarmonizeProject));
set('W', 'W: project / library / session lifecycle (open, save, archive)',
    qw(Open OpenWithUpgrade OpenServerProject Retrieve RetrieveWithUpgrade Save SaveAs Archive));
set('W', 'W: multiuser marking, UMAC activation', qw(MarkObjects UnmarkObjects Activate Deactivate ActivateRuntimeSessionTimeout DeactivateRuntimeSessionTimeout
    DeactivateAnonymousUser LogoffFromSafetyOfflineProgram));
set('X', 'X: delete / remove / disconnect on the working copy',
    qw(Delete Remove Disconnect DisconnectFromSubnet DisconnectFromIoSystem DisconnectFromPort UnAssignDeviceFunctionRight Discard CleanUpLibrary
       CleanSystemGeneratedObjects ResetTestResult));
set('X', 'X: close without implicit save (unsaved changes are lost)', qw(Close));
set('D', 'D: online / device access', qw(GoOnline GoOffline GoOnlineToPrimary GoOnlineToBackup Download DownloadToPrimary DownloadToBackup
    ParameterUpload StationUpload CompareToOnline GetAccessibleDevices GetFingerprintData ApplyConfiguration CreateSnapshot LoadSnapshotAsActualValues
    LoadStartValuesAsActualValues ResetPlcMasterSecret SetPlcMasterSecret));
set('D', 'D: passwords, protection and credentials (never echoed; one-time token)',
    qw(SetPassword ChangePassword Change Define Protect Unprotect ProtectProject ProtectAllPlcConfiguration ProtectAllPlcConfigurationWithPassword
       UnprotectAllPlcConfiguration Reset ResetPassword LoginToSafetyOfflineProgram SetSafetyOfflineProgramPassword RevokeSafetyOfflineProgramPassword));

# ShortType.Name overrides -> [class, group, verify-note]
my %T = (
  'HmiUnified.HmiConnections.OpcUaAlarm.Import' => ['W', undef, undef],
  'Hmi.ConstValue..ctor' => ['R', 'R: value-type constructors (argument values, no side effect)', undef],
  'Hmi.NullableDateTime..ctor' => ['R', 'R: value-type constructors (argument values, no side effect)', undef],
  'VersionControl.Workspace.ExportObject' => ['W', 'W: version control (VCI) workspace mapping', 'creates a mapped object'],
  'VersionControl.Workspace.ConnectObject' => ['W', 'W: version control (VCI) workspace mapping', undef],
  'VersionControl.MappedObject.Synchronize' => ['X', 'X: synchronize / external systems (may overwrite)', 'direction depends on SynchronizationMode; may overwrite project objects'],
  'Umac.UmcServerConfigurator.Synchronize' => ['X', 'X: synchronize / external systems (may overwrite)', 'overwrites the UMAC copy from the UMC server'],
  'Umac.UmacConfigurator.ActivateAnonymousUser' => ['X', 'X: security-relevant configuration', 'weakens access control'],
  'Multiuser.ProjectServer.AddProjectToServer' => ['X', 'X: synchronize / external systems (may overwrite)', 'changes the multiuser server'],
  'Multiuser.ProjectServerGroup.AddProjectToServer' => ['X', 'X: synchronize / external systems (may overwrite)', 'changes the multiuser server'],
  'Multiuser.ProjectServer.DeleteLocalSessionFromServer' => ['X', undef, undef],
  'Multiuser.ProjectServer.DeleteConnection' => ['X', undef, undef],
  'Multiuser.LocalSession.CloseAndCommit' => ['X', 'X: synchronize / external systems (may overwrite)', 'commits to the multiuser server'],
  'Safety.GlobalSettings.GenerationOfDefaultFailsafeProgram' => ['W', 'W: safety global settings (getter overload is R, explicit)', undef],
  'Safety.GlobalSettings.ManagementOfFailsafeInSoftwareUnitsEnvironment' => ['W', 'W: safety global settings (getter overload is R, explicit)', undef],
  'Safety.GlobalSettings.SafetyModificationsPossible' => ['W', 'W: safety global settings (getter overload is R, explicit)', undef],
  'Safety.GlobalSettings.UsernameForFChangeHistory' => ['W', 'W: safety global settings (getter overload is R, explicit)', undef],
  'Safety.SafetyPrintout.Print' => ['R', undef, 'writes/overwrites a printout file outside the project'],
  'SW.Loader.LoadableProvider.GenerateLoadable' => ['W', undef, 'writes a loadable file; may compile'],
  'Safety.SafetyBaseIdProvider.GenerateBaseId' => ['W', undef, 'assigns the F-base id'],
  'HW.DeviceItem.ChangeType' => ['W', undef, 'replaces the module type in place'],
  'HW.HardwareObject.CompareTo' => ['R', undef, 'target may be an online device'],
  'SW.PlcSoftware.CompareTo' => ['R', undef, 'target may be an online device'],
  'Umac.UmcServerConfigurator.CheckConsistency' => ['R', undef, 'contacts the UMC server'],
  'Connection.ConfigurationPcInterface.GetAccessibleDevices' => ['D', undef, 'network scan; read-only but touches devices'],
  'Connection.ConnectionConfiguration.ApplyConfiguration' => ['D', undef, undef],
  'SW.Blocks.Interface.ValueService.CreateSnapshot' => ['D', undef, 'snapshot of actual values read from the PLC'],
  'Library.Types.LibraryType.UpdateCheck' => ['R', undef, undef],
);
# Every TeamcenterGateway call (except pure reads) talks to an external PLM system -> X.
my %TC_R = map { $_ => 1 } qw(Search GetTeamcenterCustomAttributes);

open my $in, '<', $tsv or die;
my (%pairs, %names_by_type);
while (<$in>) {
    chomp; my ($kind, $name, $type, $id) = split /\t/;
    next unless $kind eq 'method' || $kind eq 'constructor';
    next if excluded($id, $type, $name);
    my $s = $type; $s =~ s/^Siemens\.Engineering\.//;
    push @{$pairs{"$type\t$name"}}, $id;
    $names_by_type{$type}{$name} = 1;
}
my (%groups, %verify, @explicit, @missing);
for my $k (sort keys %pairs) {
    my ($type, $name) = split /\t/, $k;
    my $s = $type; $s =~ s/^Siemens\.Engineering\.//;
    my ($c, $g, $v);
    if (my $o = $T{"$s.$name"}) { ($c, $g, $v) = @$o; }
    if ($s =~ /^TeamcenterGateway\./ && !$c) {
        if ($TC_R{$name} || $N{$name} && $N{$name}[0] eq 'R') { $c = 'R'; }
        else { ($c, $g, $v) = ('X', 'X: Teamcenter gateway (external PLM system)', undef); }
    }
    if (!$c || !$g) {
        my $d = $N{$name};
        if (!$d) { if ($c) { $g = "$c: other type-specific entries"; goto DONE; } push @missing, "$s.$name"; next; }
        $c //= $d->[0];
        $g //= ($c eq $d->[0] ? $d->[1] : undef);
        $g //= "$c: misc";
    }
    DONE:
    my @ids = @{$pairs{$k}};
    my $short = $name eq '.ctor' ? '#ctor' : $name;
    my $base = "M:$type.$short";
    my @noparen = grep { !/\(/ && !/``/ } @ids;
    my $collide = grep { $_ ne $name && index($_, $name) == 0 } keys %{$names_by_type{$type}};
    my @lines;
    if (!@noparen) {
        my @gen = grep { /``/ } @ids;
        push @lines, (@gen && !$collide) ? $base : "$base(";
        push @lines, "$base``" if @gen && $collide;
    } elsif (!$collide) {
        push @lines, $base;
    } else {
        push @explicit, [$_, $c, $g, $v] for @noparen;
        push @lines, "$base(" if @ids > @noparen;
    }
    # Safety.GlobalSettings getter/setter pairs: parameterless overload is a getter -> R.
    if ($s eq "Safety.GlobalSettings" && $name =~ /^(GenerationOfDefaultFailsafeProgram|ManagementOfFailsafeInSoftwareUnitsEnvironment|SafetyModificationsPossible|UsernameForFChangeHistory)$/ && @noparen) {
        @lines = ("$base(");
        push @explicit, [$_, 'R', $g, undef] for @noparen;
    }
    push @{$groups{"$c\t$g"}}, map { [$_, $v] } @lines;
}
die "unclassified names:\n" . join("\n", @missing) . "\n" if @missing;
open my $o, '>', $out or die;
my %cnt;
print $o "pattern = [\n";
for my $gk (sort { my ($ca) = split /\t/, $a; my ($cb) = split /\t/, $b; index('RWXD', $ca) <=> index('RWXD', $cb) or $a cmp $b } keys %groups) {
    my ($c, $g) = split /\t/, $gk;
    print $o "\n  # --- $g ---\n";
    for my $e (sort { $a->[0] cmp $b->[0] } @{$groups{$gk}}) {
        $cnt{$c}++;
        print $o "  { prefix = \"$e->[0]\", class = \"$c\" },", ($e->[1] ? "  # [VERIFY] $e->[1]" : ''), "\n";
    }
}
print $o "]\n\nmethod = [\n";
for my $e (sort { $a->[0] cmp $b->[0] } @explicit) {
    print $o "  { id = \"$e->[0]\", class = \"$e->[1]\" },  # $e->[2]", ($e->[3] ? " [VERIFY] $e->[3]" : ''), "\n";
}
print $o "]\n";
print STDERR "patterns: ", join(' ', map {"$_=$cnt{$_}"} sort keys %cnt), "; explicit: ", scalar(@explicit), "\n";
