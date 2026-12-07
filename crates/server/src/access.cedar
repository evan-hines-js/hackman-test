permit(principal, action, resource) when { [Role::"owner", Role::"admin"].contains(principal) };
permit(principal == Role::"maintainer", action in [
  Action::"view_runs", Action::"cancel_runs", Action::"manage_runners",
  Action::"manage_secrets", Action::"manage_variables"
], resource);
permit(principal, action == Action::"view_runs", resource) when { [Role::"member", Role::"viewer"].contains(principal) };
permit(principal, action == Action::"search_claims", resource) when { [Role::"member", Role::"maintainer"].contains(principal) };
