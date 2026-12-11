{
  schemaVersion = 1;
  cluster = {
    name = "evaluation";
    bootstrapNode = "test-01";
    apiServer = "https://192.0.2.11:6443";
    podCIDR = "10.42.0.0/16";
    serviceCIDR = "10.43.0.0/16";
    tokenFile = "/var/lib/flow-like/secrets/k3s-token";
  };
  network = { prefixLength = 24; gateway = "192.0.2.1"; dnsServers = [ "192.0.2.53" ]; mtu = 1500; };
  admin = { user = "operator"; sshAuthorizedKeys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGkNc/zuO+GZVkkdW1ua26PcmmB8N0TiNInYsJgUG8I4 evaluation-only" ]; };
  nodes = map (spec: {
    system = "x86_64-linux";
    interface = "ens18";
    rootUUID = "11111111-1111-4111-8111-111111111111";
    efiUUID = "ABCD-1234";
    dataUUID = "22222222-2222-4222-8222-222222222222";
  } // spec) [
    { name = "test-01"; ipv4 = "192.0.2.11"; roles = [ "control-plane" "worker" "storage" ]; }
    { name = "test-02"; ipv4 = "192.0.2.12"; roles = [ "control-plane" ]; }
    { name = "test-03"; ipv4 = "192.0.2.13"; roles = [ "worker" "storage" ]; }
    { name = "test-backup"; ipv4 = "192.0.2.14"; roles = [ "backup" ]; }
  ];
}
